package io.pico.android;

import com.jcraft.jsch.Channel;
import com.jcraft.jsch.ChannelExec;
import com.jcraft.jsch.ChannelDirectTCPIP;
import com.jcraft.jsch.ChannelShell;
import com.jcraft.jsch.ChannelSubsystem;
import com.jcraft.jsch.HostKey;
import com.jcraft.jsch.HostKeyRepository;
import com.jcraft.jsch.JSch;
import com.jcraft.jsch.JSchAlgoNegoFailException;
import com.jcraft.jsch.JSchException;
import com.jcraft.jsch.JSchHostKeyException;
import com.jcraft.jsch.Proxy;
import com.jcraft.jsch.Session;
import com.jcraft.jsch.SocketFactory;
import com.jcraft.jsch.UserInfo;

import java.io.IOException;
import java.io.FilterInputStream;
import java.io.ByteArrayOutputStream;
import java.io.ByteArrayInputStream;
import java.io.InputStream;
import java.io.InterruptedIOException;
import java.io.OutputStream;
import java.net.ConnectException;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.net.UnknownHostException;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.Locale;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

/** One transport per tab. A persistent jump runs the inner SSH client on the gateway. */
public final class Ssh implements AutoCloseable {
    public interface Remote {
        String exec(String command, byte[] input) throws Exception;
        default void legacyPath(boolean old) {}
    }
    private static final String COMPAT_TERM="xterm-256color";
    private volatile String termType;
    String termType(){return termType;}
    private volatile boolean legacyPath;
    private String serverPath(String command){
        return legacyPath?command.replace("$HOME/.local/bin/pico-server","$HOME/.local/bin/relay-server"):command;
    }
    interface PinCheck { boolean matches(String host,int port,byte[] key); }
    interface Inspection<T> { T read(Remote remote) throws Exception; }
    static final String GROUP_LIST="PICO_ORIGINS=1 \"$HOME/.local/bin/pico-server\" list --json && { f=\"${XDG_STATE_HOME:-$HOME/.local/state}/pico/layouts-v1\"; if [ -f \"$f\" ]; then printf '\\nPICO-LAYOUTS-1\\n'; head -c 32769 \"$f\"; fi; }";
    static final String LIST_RELAY="PICO_ORIGINS=1 exec \"$HOME/.local/bin/pico-server\" list --json";
    public interface Listener {
        default String deviceName(){return "";}
        default String loginScript() throws IOException {return null;}
        default byte[] terminfoScript() throws IOException { return null; }
        default String prepareRelay(Remote remote) throws Exception { return null; }
        default Host targetCredentials(Host endpoint) throws Exception { return endpoint; }
        // Only a new, validated persistent jump can request a target password.
        default byte[] jumpPassword() throws Exception { return null; }
        default void jumpPasswordFailed() {}
        default boolean resuming() { return false; }
        default boolean automatic() { return false; }
        default void slow(boolean slow) {}
        default boolean viewport() { return false; }
        // Called before authentication. The owner must check its pin or request first-use approval.
        boolean verify(String host, int port, String algorithm, byte[] key);
        void connected();
        void data(byte[] data);
        void ended(String reason);
    }

    public static final class Host {
        final String host, user, password, passphrase;
        final int port;
        final byte[] key;

        public Host(String host, int port, String user, String password, byte[] key, String passphrase) {
            this.host = host;
            this.port = port;
            this.user = user;
            this.password = password;
            this.key = key == null ? null : key.clone();
            this.passphrase = passphrase;
        }
    }

    private static final int CONNECT_MS = 20_000;
    private static final ScheduledThreadPoolExecutor CLOCK = new ScheduledThreadPoolExecutor(
            1, task -> daemon("ssh-watch", task));
    static { CLOCK.setRemoveOnCancelPolicy(true); }

    private static Thread daemon(String name, Runnable task) {
        Thread thread = new Thread(task, name);
        thread.setDaemon(true);
        return thread;
    }

    private final Listener listener;
    private final AtomicBoolean closed = new AtomicBoolean();
    private final ThreadPoolExecutor writer = new ThreadPoolExecutor(
            1, 1, 10, TimeUnit.SECONDS, new ArrayBlockingQueue<>(1024),
            task -> daemon("ssh-write", task));
    private volatile Thread reader;
    // A shell owns only its channel. The authenticated session(s), socket
    // and timeout monitoring live until the last sibling releases them.
    private static final class Connection {
        final java.util.concurrent.CopyOnWriteArrayList<Ssh> owners=new java.util.concurrent.CopyOnWriteArrayList<>();
        volatile Socket socket;
    }
    private Connection connection=new Connection();
    private boolean released;
    private volatile Session gateway, destination;
    private volatile Channel shell;
    private volatile OutputStream output;
    private volatile String failure;
    public enum RelayResult { DISCONNECTED, FINISHED, REJECTED }
    private volatile RelayResult relayResult = RelayResult.DISCONNECTED;
    public RelayResult relayResult() { return relayResult; }
    private volatile boolean exitedNormally;
    private volatile boolean transportFailure;
    boolean transportFailure() { return transportFailure; }
    /** True only for a confirmed zero exit of the interactive SSH channel. */
    public boolean exitedNormally() { return exitedNormally; }
    private volatile int[] size;
    private volatile boolean monitoring;

    private volatile ScheduledFuture<?> warning;
    private final Object warningLock=new Object();
    private boolean warned;

    // Observe the SSH socket, including keepalive replies. A quiet shell (or a
    // password prompt with echo disabled) is not evidence of a broken link.
    private final class Transport implements SocketFactory {
        public Socket createSocket(String host,int port) throws IOException {
            Socket s=new Socket();
            connection.socket=s;
            try {
                if (closed.get()) throw new InterruptedIOException();
                s.connect(new InetSocketAddress(host,port),connectTimeout());
                return s;
            } catch (IOException | RuntimeException failure) {
                s.close();
                throw failure;
            }
        }
        public OutputStream getOutputStream(Socket s) throws IOException {return s.getOutputStream();}
        public InputStream getInputStream(Socket s) throws IOException {
            return new FilterInputStream(s.getInputStream()) {
                @Override public int read(byte[] b,int off,int len) throws IOException {
                    try {
                        int n=super.read(b,off,len);
                        if(n>0)for(Ssh owner:connection.owners)if(owner.warning!=null)owner.clearWarning();
                        return n;
                    } catch (SocketTimeoutException timeout) {
                        // JSch sends its own keepalive on this timeout.
                        for(Ssh owner:connection.owners)owner.awaitReply();
                        throw timeout;
                    }
                }
            };
        }
    }
    private int connectTimeout(){return listener.automatic()?8_000:CONNECT_MS;}
    private void awaitReply(){
        synchronized(warningLock){
            if(!monitoring||closed.get()||warning!=null)return;
            warning=CLOCK.schedule(()->{
                synchronized(warningLock){
                    if(warning==null||closed.get())return;
                    warned=true;
                    listener.slow(true);
                }
            },2,TimeUnit.SECONDS);
        }
    }
    private void clearWarning(){
        synchronized(warningLock){
            if(warning!=null)warning.cancel(false);
            warning=null;
            if(warned&&!closed.get())listener.slow(false);
            warned=false;
        }
    }

    public Ssh(Listener listener) {
        connection.owners.add(this);
        this.listener = listener;
        writer.allowCoreThreadTimeOut(true);
    }

    // A one-shot login for discovery. It never goes through run(), so a missing
    // or unsupported service cannot fall back to opening a shell or a jump.
    static <T> T inspect(Host owner,PinCheck pins,Inspection<T> query) throws Exception {
        Ssh ssh=new Ssh(new Listener(){
            public boolean verify(String host,int port,String algorithm,byte[] raw){
                return pins.matches(host,port,raw);
            }
            public void connected(){}
            public void data(byte[] ignored){}
            public void ended(String ignored){}
        });
        ScheduledFuture<?> deadline=CLOCK.schedule(ssh::close,18,TimeUnit.SECONDS);
        try{
            ssh.login(owner,false);
            return query.read(ssh.firstHop());
        }finally{
            deadline.cancel(false);
            ssh.closed.set(true);
            ssh.writer.shutdownNow();
            ssh.disconnect();
        }
    }

    // Reuse a live login via a separate non-PTY channel. In an ordinary
    // direct-tcpip session destination is the *inner* host, never query it.
    Remote firstHop(){
        return new Remote(){
            public String exec(String command,byte[] input) throws Exception{return execute(command,input);}
            public void legacyPath(boolean old){legacyPath=old;}
        };
    }

    public void connect(Host target, Host jump, int cols, int rows) {
        connect(target, jump, cols, rows, 0, 0);
    }
    public synchronized void connect(Host target, Host jump, int cols, int rows, int width, int height) {
        if (reader != null || closed.get()) throw new IllegalStateException("会话已使用");
        size = dimensions(cols, rows, width, height);
        // Clear the captured credentials before entering the potentially long-lived receive loop.
        Host[] endpoints = {target, jump};
        reader = daemon("ssh-read", () -> run(endpoints,null,null,null));
        reader.start();
    }

    synchronized boolean splitFrom(Ssh from,String cwd,String parent,String id,int cols,int rows,int width,int height){
        if(reader!=null||closed.get())return false;
        synchronized(from){
            if(from.released||from.closed.get()||from.output==null||!from.destination.isConnected())return false;
            connection.owners.remove(this);
            connection=from.connection;
            connection.owners.add(this);
            gateway=from.gateway;
            destination=from.destination;
            legacyPath=from.legacyPath;
            termType=from.termType;
        }
        size=dimensions(cols,rows,width,height);
        reader=daemon("ssh-split",()->run(null,cwd,parent,id));
        reader.start();
        return true;
    }

    private static String quote(String value){return "'"+value.replace("'","'\\''")+"'";}

    private void run(Host[] endpoints,String cwd,String parent,String splitId) {
        boolean shared=endpoints==null;
        String stage = shared?"分屏":endpoints[1] == null ? "目标服务器" : "跳板机";
        String reason = "连接已关闭";
        boolean cleanExit = false;
        ScheduledFuture<?> keepalive = null;
        try {
            boolean via = !shared && endpoints[1] != null;
            if(!shared)login(via ? endpoints[1] : endpoints[0], via);
            // Probe, install, resume and end always use the first authenticated host.
            // No Relay commands ever run on a target behind the gateway.
            stage = "持久化会话";
            String sessionId = shared?splitId:listener.prepareRelay(firstHop());
            if (closed.get()) return;
            if (sessionId == null && listener.resuming()) {
                transportFailure = !destination.isConnected();
                reason = "持久化会话暂时无法恢复";
                return;
            }
            String attach = null;
            if (sessionId != null) {
                destination.setServerAliveInterval(5_000);
                destination.setServerAliveCountMax(2);
                monitoring=true;
                if (shared) {
                    if(parent==null||!parent.matches("[a-f0-9]{32}"))throw new IOException("无效的源会话");
                    attach=relayCommand("split",sessionId)+" "+parent;
                } else if (listener.resuming()) attach=relayCommand("resume", sessionId);
                else if (via) {
                    attach=jumpCommand("jump",sessionId, endpoints[0]);
                    if(attach==null){reason="跳板持久化会话需要标准主机名和用户名";return;}
                    byte[] secret=listener.jumpPassword();
                    if(secret!=null){
                        try{
                            if(closed.get())return;
                            stage="跳板机密码转交";
                            execute(jumpCommand("prepare-jump",sessionId,endpoints[0]),secret,true);
                        }catch(InterruptedException interrupted){throw interrupted;}
                        catch(Exception unavailable){
                            if(closed.get()||!destination.isConnected())throw unavailable;
                            listener.jumpPasswordFailed();
                        }finally{Arrays.fill(secret,(byte)0);}
                    }
                } else attach=relayCommand("attach",sessionId);
            } else if (via) {
                stage = "目标服务器";
                Host auth=listener.targetCredentials(endpoints[0]);
                if(auth==null||closed.get()){reason="已取消连接";return;}
                login(auth, false);
            }
            if(sessionId==null&&gateway!=null){
                // A direct-tcpip channel has no socket timeout to trigger automatic keepalives.
                keepalive = CLOCK.scheduleWithFixedDelay(() -> enqueue(() -> {
                    if (destination.isConnected()) destination.sendKeepAliveMsg();
                }), 30, 30, TimeUnit.SECONDS);
            }
            if(endpoints!=null)Arrays.fill(endpoints, null);
            stage = "终端";
            Channel channel;
            int[] initial = size;
            if (sessionId != null) {
                ChannelExec exec = (ChannelExec) destination.openChannel("exec");
                exec.setPty(true);
                exec.setPtyType(COMPAT_TERM, initial[0], initial[1], initial[2], initial[3]);
                exec.setEnv("COLORTERM", "truecolor");
                String prefix=listener.viewport()?"PAWSSH_VIEWPORT=1 PICO_GROUP_RESIZE=1 ":"";
                if(listener.viewport()&&!listener.resuming()){
                    String label=RelaySessions.deviceHex(listener.deviceName());
                    if(!label.isEmpty())prefix+="PICO_ORIGIN="+label+" ";
                }
                exec.setCommand(serverPath(prefix+attach));
                channel = exec;
            } else {
                if(!shared)termType=prepareTerm();
                if(closed.get())return;
                String script=listener.loginScript();
                if(script==null){
                    ChannelShell ordinary=(ChannelShell)destination.openChannel("shell");
                    ordinary.setPtyType(termType,initial[0],initial[1],initial[2],initial[3]);
                    ordinary.setEnv("COLORTERM","truecolor");
                    channel=ordinary;
                }else{
                    ChannelExec terminal=(ChannelExec)destination.openChannel("exec");
                    terminal.setPty(true);
                    terminal.setPtyType(termType,initial[0],initial[1],initial[2],initial[3]);
                    terminal.setCommand("exec sh -c "+quote(script)+" pico "+quote(cwd==null?"":cwd));
                    channel=terminal;
                }
            }
            synchronized(this){
                if(closed.get()){channel.disconnect();return;}
                shell = channel;
            }
            InputStream input = channel.getInputStream();
            OutputStream sink = channel.getOutputStream();
            channel.connect(connectTimeout());
            if (closed.get()) return;
            output = sink;
            if (initial != size) enqueue(this::resizeRemote);
            listener.connected();
            byte[] bytes = new byte[16384];
            int n;
            while (!closed.get() && (n = input.read(bytes)) >= 0) {
                if (n != 0) listener.data(Arrays.copyOf(bytes, n));
            }
            if (!closed.get()) {
                // EOF by itself is ambiguous: it can also mean transport loss.
                int rc = exitStatus(channel);
                cleanExit = rc == 0;
                if (sessionId == null) {
                    if (rc < 0) reason = "服务器连接已断开";
                    else if (rc != 0) reason = "终端异常退出 · " + rc;
                } else switch (rc) {
                    case 0, 4 -> {
                        relayResult = RelayResult.FINISHED;
                        reason = "远端会话已结束";
                    }
                    case 3, -1 -> reason = "服务器连接已断开";
                    default -> {
                        relayResult = RelayResult.REJECTED;
                        reason = shared ? "分屏失败，请检查远端目录并升级 pico-server" : rc == 2 ? "会话已在其他连接中打开" : "无法接入远端会话";
                    }
                }
            }
        } catch (Exception | LinkageError error) {
            if (retryable(error)) transportFailure = true;
            if (!closed.get()) reason = stage + " · " + describe(error);
        } finally {
            boolean aborted = closed.getAndSet(true);
            monitoring=false;
            clearWarning();
            exitedNormally = cleanExit && !aborted && failure == null;
            output = null;
            if (keepalive != null) keepalive.cancel(false);
            writer.shutdownNow();
            disconnect();
            listener.ended(failure == null ? reason : failure);
        }
    }

    Channel pasteChannel(String jumpSession) throws Exception {
        Session target=destination;
        if(closed.get() || target==null || !target.isConnected() || shell==null || !shell.isConnected())
            throw new IOException("SSH 已断开");
        if(jumpSession!=null) {
            if(legacyPath)throw new IOException("请先升级跳板机的 pico-server");
            ChannelExec exec=(ChannelExec)target.openChannel("exec");
            exec.setPty(false);
            exec.setCommand(relayCommand("sftp",jumpSession));
            return exec;
        }
        ChannelSubsystem files=(ChannelSubsystem)target.openChannel("subsystem");
        files.setPty(false);
        files.setWantReply(true);
        files.setSubsystem("sftp");
        return files;
    }

    private static String relayCommand(String verb,String id){
        if (!id.matches("[a-f0-9]{32}")) throw new IllegalArgumentException("会话标识无效");
        return "exec \"$HOME/.local/bin/pico-server\" "+verb+" "+id;
    }

    static byte[] passwordBytes(String password){
        if(password.isEmpty()||password.indexOf('\0')>=0||password.indexOf('\r')>=0||password.indexOf('\n')>=0)return null;
        byte[] secret=password.getBytes(StandardCharsets.UTF_8);
        if(secret.length<=4096)return secret;
        Arrays.fill(secret,(byte)0);
        return null;
    }

    private static String jumpCommand(String verb,String id,Host target){
        // These arguments pass through the gateway's login shell. Only allow
        // literal host/user tokens, never options, expansions or credentials.
        if(!target.host.matches("[A-Za-z0-9._:][A-Za-z0-9._:-]{0,254}")
                || !target.user.matches("[A-Za-z0-9._][A-Za-z0-9._-]{0,254}")
                || target.port<1 || target.port>65535)return null;
        return relayCommand(verb,id)+" "+target.host+" "+target.port+" "+target.user;
    }

    // A server may send EOF just before the exit-status channel request.
    private int exitStatus(Channel channel) throws InterruptedException {
        for(int i=0;i<100 && channel.getExitStatus()<0 && !channel.isClosed()
                && !closed.get() && destination.isConnected();i++) Thread.sleep(10);
        return channel.getExitStatus();
    }

    // This bounded non-PTY channel carries only fixed commands and the bundled installer.
    // For ordinary direct-tcpip connections the probe precedes the inner login.
    private String execute(String command,byte[] input) throws Exception {
        return execute(command,input,false);
    }
    private String execute(String command,byte[] input,boolean sensitive) throws Exception {
        return execute(gateway!=null?gateway:destination,command,input,sensitive,input.length>1024*1024?120:25);
    }

    // An ordinary tunnel owns a second authenticated session. Only that
    // destination should receive the terminfo entry, never the TCP proxy.
    private String prepareTerm() throws InterruptedException {
        try {
            byte[] script=listener.terminfoScript();
            if(script!=null){
                String reply=execute(destination,"sh -s",script,false,5);
                if(reply.equals("xterm-pico")||reply.endsWith("\nxterm-pico"))return "xterm-pico";
            }
        } catch(InterruptedException interrupted){ throw interrupted; }
        catch(Exception unavailable){ /* The server may disallow exec requests. */ }
        return COMPAT_TERM;
    }

    private String execute(Session session,String command,byte[] input,boolean sensitive,int seconds) throws Exception {
        if(closed.get()||session==null||!session.isConnected())throw new IOException("SSH 已断开");
        ChannelExec exec=(ChannelExec)session.openChannel("exec");
        // The installer streams a static binary including the terminal engine.
        ScheduledFuture<?> deadline=CLOCK.schedule(exec::disconnect,seconds,TimeUnit.SECONDS);
        try {
            exec.setCommand(serverPath(command));
            exec.setInputStream(new ByteArrayInputStream(input));
            exec.setErrStream(new OutputStream(){public void write(int ignored){}},true);
            InputStream stream=exec.getInputStream();
            exec.connect(Math.min(10,seconds)*1000);
            ByteArrayOutputStream out=new ByteArrayOutputStream();
            byte[] block=new byte[1024];
            int limit=(LIST_RELAY.equals(command)||GROUP_LIST.equals(command))?65536:8192;
            int total=0;
            try{
                for(int n;(n=stream.read(block))!=-1;){
                    if((total+=n)>limit)throw new IOException("服务器响应过长");
                    if(!sensitive)out.write(block,0,n);
                }
            }finally{if(sensitive)Arrays.fill(block,(byte)0);}
            if(exitStatus(exec)!=0)throw new IOException("远程命令未成功");
            return new String(out.toByteArray(),StandardCharsets.UTF_8).trim();
        } finally { deadline.cancel(false);exec.disconnect(); }
    }

    public boolean endRelay(String id) {
        try { execute(relayCommand("end",id),new byte[0]);return true; }
        catch(Exception failure){return false;}
    }

    private void login(Host host, boolean firstHop) throws Exception {
        if (closed.get()) throw new InterruptedIOException();
        JSch client = new JSch();
        Session session = client.getSession(host.user, host.host, host.port);
        if (firstHop) gateway = session;
        destination = session;
        session.setDaemonThread(true);
        session.setHostKeyRepository(new Pins(host.host, host.port));
        session.setConfig("StrictHostKeyChecking", "yes");
        session.setServerAliveInterval(20_000);
        session.setServerAliveCountMax(3);
        if (host.key != null && host.key.length > 0) {
            byte[] secret = host.passphrase == null || host.passphrase.isEmpty()
                    ? null : host.passphrase.getBytes(StandardCharsets.UTF_8);
            byte[] key = host.key.clone();
            try {
                client.addIdentity("relay", key, null, secret);
            } finally {
                Arrays.fill(key, (byte) 0);
                if (secret != null) Arrays.fill(secret, (byte) 0);
            }
            session.setConfig("PreferredAuthentications", "publickey");
        } else {
            session.setConfig("PreferredAuthentications", "password,keyboard-interactive");
            if (host.password != null) {
                byte[] password = host.password.getBytes(StandardCharsets.UTF_8);
                try { session.setPassword(password); }
                finally { Arrays.fill(password, (byte) 0); }
            }
        }
        if (!firstHop && gateway != null) session.setProxy(new Jump(gateway));
        else session.setSocketFactory(new Transport());
        // Also bounds waiting for a banner through a channel with no underlying Socket.
        ScheduledFuture<?> deadline = CLOCK.schedule(() -> abort("SSH 握手超时"),
                listener.automatic()?15:120, TimeUnit.SECONDS);
        try {
            if (closed.get()) throw new InterruptedIOException();
            session.connect(connectTimeout());
        } finally {
            deadline.cancel(false);
            client.removeAllIdentity();
        }
    }

    public void send(byte[] data) {
        OutputStream sink = output;
        if (sink == null || data.length == 0 || closed.get()) return;
        byte[] copy = data.clone();
        enqueue(() -> {
            sink.write(copy);
            sink.flush();
        });
    }

    private static int[] dimensions(int cols, int rows, int width, int height) {
        return new int[]{Math.max(1, cols), Math.max(1, rows), Math.max(0,width), Math.max(0,height)};
    }

    public void resize(int cols, int rows) { resize(cols,rows,0,0); }
    public void resize(int cols, int rows, int width, int height) {
        if (closed.get()) return;
        size = dimensions(cols, rows, width, height);
        if (output != null) enqueue(this::resizeRemote);
    }

    void followInput(int flags){
        int[] grid=size;
        int pixels=RelayViewport.groupSize(flags,grid[2],grid[3]);
        if(pixels!=0)enqueue(()->{
            if(shell instanceof ChannelExec relay && grid==size)
                relay.setPtySize(grid[0],grid[1],pixels>>>16,pixels&65535);
        });
    }
    void clearGroupTag(){enqueue(this::resizeRemote);}
    private void resizeRemote() {
        int[] current = size;
        if (shell instanceof ChannelShell normal) normal.setPtySize(current[0],current[1],current[2],current[3]);
        else if (shell instanceof ChannelExec relay) relay.setPtySize(current[0],current[1],current[2],current[3]);
    }

    private interface Write { void perform() throws Exception; }

    private void enqueue(Write write) {
        if (closed.get()) return;
        try {
            writer.execute(() -> {
                if (closed.get()) return;
                try { write.perform(); }
                catch (Exception e) { abort("网络写入失败"); }
            });
        } catch (RejectedExecutionException e) {
            abort("网络写入积压，连接已关闭");
        }
    }

    @Override public void close() { abort(null); }

    private void abort(String message) {
        if (!closed.compareAndSet(false, true)) return;
        failure = message;
        if(message!=null)transportFailure=true;
        Thread worker = reader;
        if (worker != null) worker.interrupt();
        daemon("ssh-close", ()->{
            disconnect();
        }).start();
    }

    private synchronized void disconnect() {
        if(released)return;
        released=true;
        if(shell!=null)shell.disconnect();
        connection.owners.remove(this);
        if(!connection.owners.isEmpty())return;
        try { if(connection.socket!=null)connection.socket.close(); } catch(IOException ignored){}
        try { if (destination != null) destination.disconnect(); }
        finally { if (gateway != null && gateway != destination) gateway.disconnect(); }
    }

    // A rejected identity, credential or algorithm requires user intervention.
    static boolean retryable(Throwable error) {
        for(Throwable cause=error;cause!=null;cause=cause.getCause()){
            if(cause instanceof JSchHostKeyException || cause instanceof JSchAlgoNegoFailException
                    || cause instanceof LinkageError)return false;
            String detail=String.valueOf(cause.getMessage()).toLowerCase(Locale.ROOT);
            if(detail.contains("auth fail")||detail.contains("auth cancel")
                    ||detail.contains("privatekey")||detail.contains("passphrase"))return false;
            if(cause instanceof java.net.SocketException || cause instanceof SocketTimeoutException
                    ||cause instanceof UnknownHostException||cause instanceof java.io.EOFException
                    ||detail.contains("connection is closed")
                    ||detail.contains("socket is closed")||detail.contains("session is down")
                    ||detail.contains("timeout")||detail.contains("connection reset"))return true;
        }
        return false;
    }

    private static String describe(Throwable error) {
        for (Throwable cause = error; cause != null; cause = cause.getCause()) {
            if (cause instanceof JSchHostKeyException) return "主机指纹未获信任";
            if (cause instanceof JSchAlgoNegoFailException) return "双方不支持共同的 SSH 算法";
            if (cause instanceof UnknownHostException) return "无法解析主机名";
            if (cause instanceof SocketTimeoutException) return "连接超时";
            if (cause instanceof ConnectException) return "无法连接，请检查地址和端口";
            if (cause instanceof LinkageError) return "当前设备缺少 SSH 所需组件";
            String detail = String.valueOf(cause.getMessage()).toLowerCase(Locale.ROOT);
            if (detail.contains("passphrase")) return "私钥口令错误";
            if (detail.contains("privatekey") || detail.contains("private key")) return "无法读取私钥";
            if (detail.contains("auth fail") || detail.contains("auth cancel")) return "认证失败，请检查用户名、密码或私钥";
            if (detail.contains("channel is not opened")) return "无法打开 SSH 通道，请检查转发权限和目标地址";
        }
        return "连接失败或已中断";
    }

    private final class Pins implements HostKeyRepository {
        private final String host;
        private final int port;
        Pins(String host, int port) { this.host = host; this.port = port; }

        @Override public int check(String name, byte[] raw) {
            try {
                String algorithm = new HostKey(name, raw).getType();
                return !closed.get() && listener.verify(host, port, algorithm, raw.clone())
                        && !closed.get() ? OK : CHANGED;
            } catch (JSchException e) {
                return CHANGED;
            }
        }
        @Override public HostKey[] getHostKey() { return new HostKey[0]; }
        @Override public HostKey[] getHostKey(String host, String type) { return getHostKey(); }
        @Override public String getKnownHostsRepositoryID() { return "pico"; }
        @Override public void add(HostKey key, UserInfo info) {}
        @Override public void remove(String host, String type) {}
        @Override public void remove(String host, String type, byte[] key) {}
    }

    /** The inner SSH session reads and writes the jump channel directly. No local listening port. */
    private static final class Jump implements Proxy {
        private final Session gateway;
        private ChannelDirectTCPIP channel;
        private InputStream input;
        private OutputStream output;

        Jump(Session gateway) { this.gateway = gateway; }

        @Override public void connect(SocketFactory ignored, String host, int port, int timeout)
                throws JSchException, IOException {
            channel = (ChannelDirectTCPIP) gateway.openChannel("direct-tcpip");
            channel.setHost(host);
            channel.setPort(port);
            input = channel.getInputStream();
            output = channel.getOutputStream();
            channel.connect(timeout);
        }

        @Override public Socket getSocket() { return null; }
        @Override public InputStream getInputStream() { return input; }
        @Override public OutputStream getOutputStream() { return output; }
        @Override public void close() { if (channel != null) channel.disconnect(); }
    }
}
