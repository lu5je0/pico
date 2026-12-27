package dev.relay.ssh;

import org.json.JSONException;
import org.json.JSONObject;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.Arrays;
import java.util.Base64;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicReference;
import java.util.regex.Matcher;
import java.util.regex.Pattern;
import java.util.zip.DeflaterOutputStream;
import java.util.zip.InflaterInputStream;

/** Single-file trzsz v1 over an SSH shell. No local paths, tunnels or shell commands. */
public final class Trzsz implements AutoCloseable {
    public interface Listener {
        void terminal(byte[] bytes);
        void send(byte[] bytes);
        OutputStream receive(String filename, long bytes) throws IOException;
        Upload upload() throws IOException;
        void progress(String name, long current, long total);
        void finished(boolean success, String detail);
    }
    public static final class Upload {
        public final String name;
        public final long size;
        public final InputStream input;
        public Upload(String name, long size, InputStream input) {
            this.name = name; this.size = size; this.input = input;
        }
    }

    private static final byte[] MARK = "::TRZSZ:TRANSFER:".getBytes(StandardCharsets.US_ASCII);
    private static final Pattern START = Pattern.compile("::TRZSZ:TRANSFER:([SRDF]):[0-9]+[.][0-9]+[.][0-9]+(?::([0-9]+))?(?::[0-9]+)?");
    private static final int MAX_HEADER = 64 * 1024;
    private static final ScheduledExecutorService TIMER = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "trzsz-timeout"); t.setDaemon(true); return t;
    });
    private final Listener listener;
    private final AtomicReference<Session> active = new AtomicReference<>();
    private final byte[] probe = new byte[128];
    private int pending, shown;
    private String lastID;
    private volatile boolean closed;
    private volatile boolean discardRest;

    public Trzsz(Listener listener) { this.listener = listener; }
    public boolean busy() { return active.get() != null; }

    /** Called only by the SSH reader worker. Ordinary output bypasses the codec. */
    public void feed(byte[] bytes) {
        int pos = 0;
        while (!closed && pos < bytes.length) {
            if (discardRest) {
                while (pos < bytes.length && bytes[pos++] != '\n') {}
                if (pos > 0 && bytes[pos-1] == '\n') discardRest = false;
                continue;
            }
            Session s = active.get();
            if (s == null) {
                pos = scan(bytes, pos);
                continue;
            }
            int start = pos;
            while (pos < bytes.length && bytes[pos] != '\n') pos++;
            boolean complete = pos < bytes.length;
            int count = pos - start;
            if (complete) pos++;
            try {
                s.accept(bytes, start, count, complete);
            } catch (IOException | RuntimeException e) {
                if (!complete) discardRest = true;
                s.finish(false, e instanceof Problem ? e.getMessage() : "文件读写或协议校验失败", true);
            }
        }
    }

    private int scan(byte[] b, int pos) {
        // A normal shell emits many colons (compiler diagnostics, timestamps, IPv6).
        // Keep a single terminal callback per read, including when a marker spans reads.
        int start = pos;
        if (pending == 0) {
            int k = pos;
            while (k < b.length - 1 && !(b[k] == ':' && b[k + 1] == ':')) k++;
            if (k >= b.length - 1) {
                if (b[k] == ':') { probe[0] = ':'; pending = shown = 1; }
                listener.terminal(pos == 0 ? b : Arrays.copyOfRange(b, pos, b.length));
                return b.length;
            }
        }
        ByteArrayOutputStream visible = new ByteArrayOutputStream(b.length - pos + pending);
        while (pos < b.length) {
            if (pending == 0) {
                while (pos < b.length && b[pos] != ':') pos++;
                if (pos == b.length) break;
                if (start < pos) visible.write(b,start,pos-start);
            }
            byte c = b[pos++];
            probe[pending++] = c;
            if (pending >= MARK.length && c == '\n') {
                Matcher trigger = START.matcher(new String(probe, 0, pending, StandardCharsets.US_ASCII).trim());
                if (trigger.matches()) {
                    if (visible.size() != 0) listener.terminal(visible.toByteArray());
                    pending = shown = 0;
                    String id = trigger.group(2);
                    if (id != null && id.length() >= 13) {
                        if (id.equals(lastID)) return pos;
                        lastID = id;
                    }
                    Session s = new Session(trigger.group(1).charAt(0), id);
                    active.set(s);
                    try { s.start(); }
                    catch (IOException | RuntimeException e) {
                        s.finish(false, e instanceof Problem ? e.getMessage() : "选择文件失败", true);
                    }
                    return pos;
                }
            }
            if ((pending <= MARK.length && c != MARK[pending-1]) ||
                (pending > MARK.length && !(c == ':' || c == '.' || c == '\r' ||
                    c >= '0' && c <= '9' || pending == MARK.length + 1 && "SRDF".indexOf(c) >= 0)) ||
                    pending == probe.length) {
                int keep = c == ':' ? (pending >= 2 && probe[pending-2] == ':' ? 2 : 1) : 0;
                if (shown < pending - keep) visible.write(probe, shown, pending-keep-shown);
                shown = Math.max(0, shown - (pending-keep));
                pending = keep;
                if (keep != 0) Arrays.fill(probe, 0, keep, (byte)':');
            }
            start = pos;
        }
        if (start < pos) visible.write(b,start,pos-start);
        // A shell may stop after a colon (e.g. Password:). Do not delay its prompt.
        if (pending == 1 && shown == 0) { visible.write(':'); shown = 1; }
        if (visible.size() != 0) listener.terminal(visible.toByteArray());
        return pos;
    }

    private enum Phase { CONFIG, NUM, NAME, SIZE, DATA, MD5 }
    private static final class Problem extends IOException {
        Problem(String text) { super(text); }
    }
    private static void require(boolean ok) throws Problem {
        if (!ok) throw new Problem("文件传输协议不匹配");
    }
    private static long integer(String text) throws Problem {
        require(text.length() <= 19 && text.matches("[0-9]+"));
        try { return Long.parseLong(text); }
        catch (NumberFormatException e) { throw new Problem("文件大小无效"); }
    }
    private static String checkedName(String name) throws Problem {
        if (name == null || name.isEmpty() || name.trim().isEmpty() || name.equals(".") || name.equals("..")
            || name.getBytes(StandardCharsets.UTF_8).length > 255
            || name.matches("(?s).*[/\\\\:\\p{Cc}\\p{Cf}\\p{Zl}\\p{Zp}].*"))
            throw new Problem("文件名无效或包含路径");
        return name;
    }
    private static byte[] utf8(String value) { return value.getBytes(StandardCharsets.UTF_8); }
    private static String encode(byte[] raw, int len) throws IOException {
        ByteArrayOutputStream output = new ByteArrayOutputStream();
        try (DeflaterOutputStream z = new DeflaterOutputStream(output)) { z.write(raw, 0, len); }
        return Base64.getEncoder().encodeToString(output.toByteArray());
    }
    private static String encode(String text) throws IOException {
        byte[] b = utf8(text);
        return encode(b, b.length);
    }
    private static byte[] decode(String s, int max) throws IOException {
        ByteArrayOutputStream out = new ByteArrayOutputStream();
        try (InputStream in = new InflaterInputStream(new ByteArrayInputStream(Base64.getDecoder().decode(s)))) {
            byte[] buf = new byte[1024];
            for (int n; (n = in.read(buf)) != -1;) {
                require(out.size() + n <= max);
                out.write(buf, 0, n);
            }
        }
        return out.toByteArray();
    }
    private static MessageDigest md5() {
        // Interoperability checksum required by trzsz v1. Authentication belongs to SSH.
        try { return MessageDigest.getInstance("MD5"); }
        catch (NoSuchAlgorithmException e) { throw new IllegalStateException(e); }
    }
    private static void closeQuietly(Closeable resource) {
        if (resource != null) try { resource.close(); } catch (IOException | RuntimeException ignored) {}
    }

    private final class Session {
        final char mode;
        final boolean sending;
        final String newline;
        final MessageDigest digest = md5();
        final Packet line = new Packet();
        final byte[] work = new byte[64 * 1024];
        volatile InputStream source;
        volatile OutputStream target;
        volatile boolean picking, confirmed, incomplete;
        boolean tmux;
        volatile long last = System.nanoTime();
        volatile ScheduledFuture<?> timer;
        Phase phase = Phase.CONFIG;
        long size, offset;
        int sent, block = work.length;
        byte[] expected;
        String name;

        Session(char mode, String id) {
            this.mode = mode;
            sending = mode == 'R';
            newline = "1".equals(id) || id != null && id.length() == 13 && id.endsWith("10") ? "!\n" : "\n";
        }
        void start() throws IOException {
            if (mode != 'S' && mode != 'R') throw new Problem("请使用 trz 或 tsz 传输单个文件");
            if (sending) {
                Upload upload = listener.upload();
                if (upload == null || upload.input == null) throw new Problem("已取消上传");
                source = upload.input;
                if (!live()) { closeQuietly(source); return; }
                name = checkedName(upload.name);
                size = upload.size;
                if (size < 0) throw new Problem("无法获取上传文件大小");
            }
            timer = TIMER.scheduleAtFixedRate(() -> {
                if (!picking && System.nanoTime() - last > TimeUnit.SECONDS.toNanos(60))
                    finish(false, "传输超时", true);
            }, 10, 10, TimeUnit.SECONDS);
            if (!live()) { timer.cancel(false); return; }
            confirmed = true;
            write("ACT", encode("{\"lang\":\"java\",\"version\":\"1.0.0\",\"confirm\":true,\"protocol\":1," +
                    "\"binary\":false,\"support_dir\":false,\"newline\":\"" + (newline.length()==2?"!":"") + "\\n\"}"));
        }
        boolean live() { return !closed && active.get() == this; }
        void write(String tag, Object data) {
            if (live()) listener.send(utf8("#" + tag + ":" + data + newline));
            last = System.nanoTime();
        }
        void accept(byte[] data, int start, int count, boolean complete) throws IOException {
            last = System.nanoTime();
            incomplete = !complete;
            // Go's default buffer grows to 10 MiB per block; keep at most one encoded block.
            int limit = !sending && phase == Phase.DATA ? 16 * 1024 * 1024 : MAX_HEADER;
            if (line.size() + count > limit) throw new Problem("传输块过大，请使用默认设置");
            line.write(data, start, count);
            if (!complete || !live()) return;
            try {
                line.trimTerminator(newline.length() == 2);
                if (line.size() == 0) return;
                if (phase == Phase.CONFIG || tmux) line.skipTmuxPrefix();
                int sep = line.colon();
                if (sep < 0) {
                    // On Ctrl-C the remote may restore the terminal without sending a protocol error.
                    if (line.startsWithEscape()) {
                        finish(false, "远端已结束传输", false);
                        listener.terminal(line.withNewline());
                        return;
                    }
                    throw new Problem("传输响应不完整");
                }
                String type = line.tag(sep);
                if ("fail".equalsIgnoreCase(type) || "EXIT".equals(type)) {
                    finish(false, "远端已取消或拒绝传输", false);
                    return;
                }
                if (phase == Phase.DATA && !sending) {
                    require("DATA".equals(type));
                    receiveBlock(line.body(sep));
                    return;
                }
                require(line.size() <= MAX_HEADER);
                String value = line.value(sep);
                if (phase == Phase.CONFIG) {
                    require(type.equals("CFG"));
                    configure(value);
                } else if (sending) {
                    require(type.equals("SUCC"));
                    uploadAck(value);
                } else receivePacket(type,value);
            } finally { line.reset(); }
        }
        void configure(String encoded) throws IOException {
            try {
                JSONObject cfg = new JSONObject(new String(decode(encoded, MAX_HEADER), StandardCharsets.UTF_8));
                if (cfg.optBoolean("binary") || cfg.optBoolean("directory") || cfg.optBoolean("fork")
                        || cfg.has("client_files") || cfg.optInt("protocol", 1) > 1)
                    throw new Problem("仅支持普通文件传输");
                tmux = cfg.optBoolean("tmux_output_junk");
                if (sending && cfg.optBoolean("overwrite"))
                    throw new Problem("为避免覆盖，请使用不带 -y 的 trz");
                block = Math.min(block, cfg.optInt("bufsize", block));
                require(block > 0);
            } catch (JSONException e) { throw new Problem("远端传输配置无效"); }
            phase = Phase.NUM;
            if (sending) write("NUM",1);
        }
        void uploadAck(String value) throws IOException {
            switch (phase) {
                case NUM -> {
                    require(integer(value)==1);
                    phase=Phase.NAME;
                    write("NAME",encode(name));
                }
                case NAME -> {
                    checkedName(StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(decode(value, 255))).toString());
                    phase=Phase.SIZE;
                    write("SIZE",size);
                }
                case SIZE -> {
                    require(integer(value)==size);
                    listener.progress(name,0,size);
                    nextBlock();
                }
                case DATA -> {
                    require(integer(value)==sent);
                    offset+=sent;
                    listener.progress(name,offset,size);
                    nextBlock();
                }
                case MD5 -> {
                    if (!MessageDigest.isEqual(expected,decode(value,16))) throw new Problem("上传文件校验失败");
                    finish(true,"已上传 "+name,true);
                }
                default -> throw new Problem("上传顺序异常");
            }
        }
        void nextBlock() throws IOException {
            if (!live()) return;
            if (offset==size) {
                source.close(); source=null;
                phase=Phase.MD5;
                expected=digest.digest();
                write("MD5",encode(expected,expected.length));
                return;
            }
            sent = source.read(work,0,(int)Math.min(size-offset,block));
            if (sent <= 0) throw new Problem("上传文件长度与声明不符");
            digest.update(work,0,sent);
            phase=Phase.DATA;
            write("DATA",encode(work,sent));
        }
        void receivePacket(String tag,String value) throws IOException {
            require(tag.equals(phase.name()));
            switch (phase) {
                case NUM -> {
                    if (integer(value)!=1) throw new Problem("请一次发送一个文件");
                    phase=Phase.NAME; write("SUCC",1);
                }
                case NAME -> {
                    name=checkedName(StandardCharsets.UTF_8.newDecoder().decode(ByteBuffer.wrap(decode(value,255))).toString());
                    phase=Phase.SIZE; write("SUCC",encode(name));
                }
                case SIZE -> {
                    size=integer(value);
                    picking=true;
                    try { target=listener.receive(name,size); }
                    finally { picking=false; last=System.nanoTime(); }
                    if (target==null) throw new Problem("已取消接收");
                    if (!live()) { closeQuietly(target); return; }
                    phase=size==0?Phase.MD5:Phase.DATA;
                    listener.progress(name,0,size);
                    write("SUCC",size);
                }
                case MD5 -> {
                    byte[] hash=digest.digest();
                    if (!MessageDigest.isEqual(hash,decode(value,16))) throw new Problem("下载文件校验失败");
                    target.close(); target=null;
                    write("SUCC",encode(hash,hash.length));
                    finish(true,"已接收 "+name,true);
                }
                default -> throw new Problem("下载顺序异常");
            }
        }
        void receiveBlock(InputStream base64) throws IOException {
            long before = offset;
            try (InputStream in = new InflaterInputStream(Base64.getDecoder().wrap(base64))) {
                for (int n; (n=in.read(work))!=-1;) {
                    if (!live()) return;
                    require(n <= size-offset && offset-before + n <= 12L*1024*1024);
                    target.write(work,0,n);
                    digest.update(work,0,n);
                    offset+=n;
                }
            }
            require(offset>before);
            listener.progress(name,offset,size);
            if (offset==size) phase=Phase.MD5;
            write("SUCC",offset-before);
        }
        void finish(boolean ok, String detail, boolean notifyPeer) {
            if (!active.compareAndSet(this,null)) return;
            if (incomplete) discardRest = true;
            if (timer!=null) timer.cancel(false);
            if (notifyPeer && !closed) try {
                String tag = ok?"EXIT":confirmed?"fail":"ACT";
                String msg = ok ? detail : confirmed?"Stopped":"{\"confirm\":false}";
                listener.send(utf8("#"+tag+":"+encode(msg)+newline));
            } catch (IOException | RuntimeException ignored) {}
            closeQuietly(source); closeQuietly(target);
            listener.finished(ok,detail);
        }
    }

    private static final class Packet extends ByteArrayOutputStream {
        void trimTerminator(boolean windows) {
            while (count>0 && (buf[count-1]=='\r' || windows && buf[count-1]=='!')) count--;
        }
        // tmux can prepend cursor motion and its status bar to the real protocol line.
        // Neither the Base64 nor numeric frame payload contains a '#'.
        void skipTmuxPrefix() {
            if (count == 0 || buf[0]=='#') return;
            for (int i=count-1;i>0;i--) if (buf[i]=='#') {
                System.arraycopy(buf,i,buf,0,count-i);
                count-=i;
                return;
            }
        }
        int colon() {
            for (int i=1;i<count && i<10;i++) if (buf[i]==':' && buf[0]=='#') return i;
            return -1;
        }
        boolean startsWithEscape(){return buf[0]==27;}
        String tag(int sep){return new String(buf,1,sep-1,StandardCharsets.US_ASCII);}
        String value(int sep){return new String(buf,sep+1,count-sep-1,StandardCharsets.US_ASCII);}
        InputStream body(int sep){return new ByteArrayInputStream(buf,sep+1,count-sep-1);}
        byte[] withNewline(){write('\n');return toByteArray();}
    }

    public void cancel() {
        Session s = active.get();
        if (s != null) CompletableFuture.runAsync(() -> s.finish(false,"已取消传输",true));
    }
    @Override public void close() {
        closed = true;
        Session s = active.get();
        if (s != null) CompletableFuture.runAsync(() -> s.finish(false,"连接已关闭",false));
    }
}
