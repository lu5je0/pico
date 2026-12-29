package io.pico.android;

import java.io.Closeable;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.nio.charset.StandardCharsets;
import java.util.Arrays;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.Executors;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicReference;

/** Single-file ZMODEM over an SSH shell. No local paths, tunnels or shell commands. */
public final class Zmodem implements AutoCloseable {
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

    private static final byte[] MARK = new byte[]{'*','*',24,'B'};
    static { System.loadLibrary("picocore"); }
    private static native byte[] nativeMarker(byte[] line, int length);
    private static native long nativeOpen(byte mode);
    private static native void nativeClose(long handle);
    private static native int nativeStep(Session host, long handle, int operation,
            byte[] bytes, int offset, int count, long size) throws IOException;
    private static final int START=0, SELECT=1, PART=2, SUCCESS=4, FAILED=5;
    private static final ScheduledExecutorService TIMER = Executors.newSingleThreadScheduledExecutor(r -> {
        Thread t = new Thread(r, "zmodem-timeout"); t.setDaemon(true); return t;
    });
    private final Listener listener;
    private final AtomicReference<Session> active = new AtomicReference<>();
    private final byte[] probe = new byte[18];
    private int pending;
    private volatile boolean closed;
    private volatile boolean owner = true;

    public Zmodem(Listener listener) { this.listener = listener; }
    public boolean busy() { return owner && !closed && active.get() != null; }

    /** Called in wire order by the same reader as feed(). A passive viewer
     * must not answer a marker or inhibit a key that takes ownership back. */
    public void setOwner(boolean value) {
        owner = value;
        if (value) return;
        pending = 0;
        Session s = active.get();
        if (s != null) {
            s.revoked = true;
            // A listener calling back from nativeStep still borrows the handle.
            if (Thread.holdsLock(s)) s.abort("", false);
            else s.finish(false, "", false);
        }
    }

    private void terminal(byte[] bytes, int from) {
        if (!closed) listener.terminal(from == 0 ? bytes : Arrays.copyOfRange(bytes, from, bytes.length));
    }

    /** Called only by the SSH reader worker. Ordinary output bypasses the codec. */
    public void feed(byte[] bytes) {
        if (bytes.length == 0) return;
        int pos = 0;
        int shown = Math.min(2, pending);
        if (pending != 0) {
            byte[] joined = Arrays.copyOf(probe, pending + bytes.length);
            System.arraycopy(bytes, 0, joined, pending, bytes.length);
            bytes = joined;
            pending = 0;
        }
        while (!closed && pos < bytes.length) {
            Session s = active.get();
            if (!owner || s != null && s.finishing.get()) {
                // No more protocol dispatches. Even a prompt in the same read
                // as the last reply must remain visible during a slow close.
                terminal(bytes, pos);
                return;
            }
            if (s == null) {
                pos = scan(bytes, pos, Math.max(pos, shown));
                continue;
            }
            if (Thread.holdsLock(s)) throw new IllegalStateException("传输回调不可重入");
            try {
                if(!s.advance(PART,bytes,pos,bytes.length-pos))terminal(bytes,pos);
            } catch (IOException | RuntimeException e) {
                s.finish(false,e instanceof Problem ? e.getMessage() : "文件读写或协议校验失败",true);
            }
            return;
        }
    }

    private int scan(byte[] bytes, int pos, int shown) {
        for(int i=pos;i<bytes.length;i++){
            if(bytes[i]!='*')continue;
            int length=Math.min(probe.length,bytes.length-i),j=0;
            for(;j<length;j++){
                int b=bytes[i+j]&255;
                if(j<MARK.length?b!=MARK[j]:Character.digit(b,16)<0)break;
            }
            if(j!=length)continue;
            System.arraycopy(bytes,i,probe,0,length);
            if(length<probe.length){
                pending=length;
                // Echo ordinary stars immediately, keeping a copy for fragmented markers.
                int end = i + Math.min(2, length);
                if (end > shown) listener.terminal(Arrays.copyOfRange(bytes, shown, end));
                return bytes.length;
            }
            byte[] trigger=nativeMarker(probe,length);
            if(trigger==null)continue;
            if (i > shown) listener.terminal(Arrays.copyOfRange(bytes, shown, i));
            Session session=new Session(trigger[0]);
            active.set(session);
            if(closed)session.finish(false,"连接已关闭",false);
            else try{session.start();}
            catch(IOException | RuntimeException e){
                session.finish(false,e instanceof Problem ? e.getMessage() : "选择文件失败",true);
            }
            return i+length;
        }
        terminal(bytes, shown);
        return bytes.length;
    }

    private static final class Problem extends IOException {
        Problem(String text) { super(text); }
    }
    private static void closeQuietly(Closeable resource) {
        if (resource != null) try { resource.close(); } catch (IOException | RuntimeException ignored) {}
    }

    /** The Rust protocol owns framing, limits, order, acknowledgements and
     * checksums. This adapter owns only the picker, streams and cancellation. */
    private final class Session {
        private final boolean upload;
        private final AtomicBoolean finishing = new AtomicBoolean();
        private long handle;
        private String name, error;
        private long size;
        private volatile InputStream source;
        private volatile OutputStream target;
        private volatile boolean picking, revoked;
        private volatile long last = System.nanoTime();
        private ScheduledFuture<?> timer;
        private boolean finalReply;

        Session(byte mode) {
            upload = mode == 'R';
            handle = nativeOpen(mode);
        }

        boolean live() { return !closed && owner && !revoked && !finishing.get() && active.get() == this; }

        void start() throws IOException {
            synchronized (this) {
                if (!live()) return;
                timer = TIMER.scheduleAtFixedRate(() -> {
                    if (!picking && System.nanoTime() - last > TimeUnit.SECONDS.toNanos(60))
                        abort("传输超时", true);
                }, 10, 10, TimeUnit.SECONDS);
            }
            advance(START, null, 0, 0);
        }

        // Called synchronously by core_zmodem.inc. File dialogs are deferred
        // until after nativeStep releases the protocol and the Java monitor.
        @SuppressWarnings("unused")
        private int onEvent(int kind, byte[] data, long done, long total) throws IOException {
            if (!live() && !(kind == 4 && finalReply && !closed && owner && !revoked)) return -1;
            switch (kind) {
                case 1 -> { return source.read(data); }
                case 2 -> target.write(data);
                case 3 -> {
                    if (upload) { source.close(); source = null; }
                    else { target.close(); target = null; }
                }
                case 4 -> listener.send(data);
                case 5 -> listener.progress(name, done, total);
                case 6 -> {
                    picking = true;
                    if (!upload) {
                        name = new String(data, StandardCharsets.UTF_8);
                        size = total;
                    }
                }
                case 7 -> error = new String(data, StandardCharsets.UTF_8);
                case 8 -> listener.terminal(data);
                default -> throw new IOException("未知传输事件");
            }
            return 0;
        }

        boolean advance(int action, byte[] bytes, int offset, int count) throws IOException {
            int result;
            synchronized (this) {
                if (!live()) return false;
                last = System.nanoTime();
                result = nativeStep(this, handle, action, bytes, offset, count, size);
                last = System.nanoTime();
            }
            if (result < 0) {
                finish(false, error == null ? "文件传输协议不匹配" : error, result != -2);
            } else if (result == 1) {
                finish(true, (upload ? "已上传 " : "已接收 ") + name, true);
            } else if (picking && live()) {
                choose();
            }
            return true;
        }

        private void choose() throws IOException {
            byte[] filename = null;
            if (upload) {
                Upload file = listener.upload();
                if (file == null || file.input == null) throw new Problem("已取消上传");
                source = file.input;
                if (!live()) { closeQuietly(source); return; }
                name = file.name;
                size = file.size;
                if (size < 0) throw new Problem("无法获取上传文件大小");
                if (name == null) throw new Problem("文件名无效");
                filename = name.getBytes(StandardCharsets.UTF_8);
            } else {
                target = listener.receive(name, size);
                if (target == null) throw new Problem("已取消接收");
                if (!live()) { closeQuietly(target); return; }
            }
            last = System.nanoTime();
            picking = false;
            advance(SELECT, filename, 0, filename == null ? 0 : filename.length);
        }

        void abort(String detail, boolean notifyPeer) {
            if (finishing.compareAndSet(false, true))
                CompletableFuture.runAsync(() -> cleanup(false, detail, notifyPeer));
        }

        void finish(boolean ok, String detail, boolean notifyPeer) {
            if (finishing.compareAndSet(false, true)) cleanup(ok, detail, notifyPeer);
        }

        private void cleanup(boolean ok, String detail, boolean notifyPeer) {
            // A provider can block in read(). Close outside the monitor to
            // allow cancellation to wake it before waiting for nativeStep.
            closeQuietly(source);
            long closingHandle;
            synchronized (this) {
                if (timer != null) timer.cancel(false);
                // The last borrow has returned and finishing prevents another.
                closingHandle = handle;
                handle = 0;
            }
            try {
                try {
                    if (notifyPeer && !closed && owner && !revoked) {
                        finalReply = true;
                        nativeStep(this, closingHandle, ok ? SUCCESS : FAILED, null, 0, 0, 0);
                    }
                } catch (IOException | RuntimeException ignored) {
                } finally {
                    nativeClose(closingHandle);
                    closeQuietly(target);
                }
                listener.finished(ok && !revoked, revoked ? "" : detail);
            } finally {
                // Never allow new input or a second transfer to overtake this
                // session's final reply or reuse its listener's staged file.
                active.compareAndSet(this, null);
            }
        }
    }

    public void cancel() {
        Session s = active.get();
        if (s != null) s.abort("已取消传输",true);
    }
    @Override public void close() {
        closed = true;
        Session s = active.get();
        if (s != null) s.abort("连接已关闭",false);
    }
}
