package io.pico.android;

import java.io.Closeable;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.nio.charset.StandardCharsets;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.util.Arrays;
import java.util.concurrent.ArrayBlockingQueue;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ThreadPoolExecutor;
import java.util.concurrent.TimeUnit;

/** A single Termux task. The temporary listener accepts one authenticated local peer. */
final class TermuxSession implements AutoCloseable {
    interface Events {
        void launch(int port, String stdin) throws IOException;
        void connected();
        void data(byte[] bytes);
        void ended(String error);
    }
    private static final int TIMEOUT_MS = 10000;
    private final ThreadPoolExecutor writer = new ThreadPoolExecutor(1, 1, 0L, TimeUnit.MILLISECONDS,
            new ArrayBlockingQueue<>(256), task -> new Thread(task, "pico-termux-input"));
    private final Events events;
    private volatile ServerSocket listener;
    private volatile Socket peer;
    private volatile boolean closed;
    private volatile OutputStream output;
    private volatile String failure;

    TermuxSession(Events events) { this.events = events; }

    // Two independent 256-bit secrets. Neither crosses argv or the network outside this device.
    private static String newCredentials() {
        byte[] random = new byte[64];
        new SecureRandom().nextBytes(random);
        StringBuilder text = new StringBuilder(128);
        for (byte b : random) text.append(Character.forDigit((b & 255) >>> 4, 16)).append(Character.forDigit(b & 15, 16));
        return text.toString();
    }

    private Socket authenticate(ServerSocket server, String secrets) throws IOException {
        byte[] expected = secrets.substring(0,64).getBytes(StandardCharsets.US_ASCII);
        long deadline = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(TIMEOUT_MS);
        while (!closed) {
            long remaining = TimeUnit.NANOSECONDS.toMillis(deadline - System.nanoTime());
            if (remaining <= 0) break;
            server.setSoTimeout((int)remaining);
            Socket candidate = server.accept();
            peer = candidate;
            boolean accepted = false;
            try {
                if (closed) break;
                candidate.setTcpNoDelay(true);
                candidate.setSoTimeout(750);
                byte[] hello = new byte[64];
                DataInputStream in = new DataInputStream(candidate.getInputStream());
                int position = 0;
                while (position < hello.length && System.nanoTime() < deadline) {
                    int n = in.read(hello, position, hello.length-position);
                    if (n < 0) break;
                    position += n;
                }
                if (position != hello.length || !MessageDigest.isEqual(expected, hello)) continue;
                accepted = true;
                return candidate;
            } catch (IOException ignored) {
                // An unrelated local client must not consume the real task's invitation.
            } finally {
                if (!accepted) discard(candidate);
            }
        }
        throw new SocketTimeoutException();
    }

    // Reuse the launch capability, never the interactive shell's socket.
    Socket fileSocket() throws IOException {
        TermuxSession invitation = new TermuxSession(events);
        try (ServerSocket server = new ServerSocket()) {
            if (closed) throw new IOException("Termux 已断开");
            server.bind(new InetSocketAddress(InetAddress.getByAddress(new byte[]{127,0,0,1}), 0),4);
            String secrets=newCredentials();
            events.launch(server.getLocalPort(),secrets);
            Socket socket=invitation.authenticate(server,secrets);
            socket.setSoTimeout(TIMEOUT_MS);
            socket.getOutputStream().write(secrets.substring(64).getBytes(StandardCharsets.US_ASCII));
            invitation.peer=null; // owned by the caller
            return socket;
        } finally { invitation.close(); }
    }

    void run(int columns, int rows, int width, int height) {
        String error = "Termux 连接中断";
        boolean connected = false;
        try (ServerSocket server = new ServerSocket()) {
            listener = server;
            if (closed) return;
            server.bind(new InetSocketAddress(InetAddress.getByAddress(new byte[]{127,0,0,1}), 0), 4);
            String secrets = newCredentials();
            if (closed) return;
            events.launch(server.getLocalPort(), secrets);
            try (Socket socket = authenticate(server, secrets)) {
                server.close();
                socket.setSoTimeout(4000);
                OutputStream out = socket.getOutputStream();
                DataInputStream in = new DataInputStream(socket.getInputStream());
                out.write(secrets.substring(64).getBytes(StandardCharsets.US_ASCII));
                out.write(dimensions(columns,rows,width,height));
                if (in.read() != 'K') throw new IOException();
                socket.setSoTimeout(0);
                if (closed) return;
                output = out;
                connected = true;
                events.connected();
                byte[] buffer = new byte[32768];
                int n;
                while (!closed && (n = in.read(buffer)) != -1) {
                    if (n > 0) events.data(Arrays.copyOf(buffer, n));
                }
                error = null;
            }
        } catch (SocketTimeoutException e) {
            error = "Termux 未响应，请检查 allow-external-apps 并重新加载设置";
        } catch (SecurityException e) {
            error = "请在应用权限中允许 pico 在 Termux 中运行命令";
        } catch (IOException | IllegalStateException e) {
            if (!connected) error = "无法启动 Termux，请检查初始化、命令权限和后台限制";
        } finally {
            boolean notify = !closed;
            close();
            if (notify) events.ended(failure == null ? error : failure);
        }
    }

    private static byte[] dimensions(int c, int r, int w, int h) {
        byte[] sizes = new byte[9];
        sizes[0] = 'R';
        int offset = 1;
        for (int size : new int[]{c,r,w,h}) {
            int value = Math.min(65535, Math.max(offset <= 3 ? 1 : 0, size));
            sizes[offset++] = (byte)(value >>> 8);
            sizes[offset++] = (byte)value;
        }
        return sizes;
    }

    void resize(int c, int r, int w, int h) { enqueue(dimensions(c,r,w,h)); }

    void send(byte[] bytes) {
        for (int offset = 0; offset < bytes.length; ) {
            int n = Math.min(65535, bytes.length - offset);
            byte[] packet = new byte[n + 3];
            packet[0] = 'D';
            packet[1] = (byte)(n >>> 8);
            packet[2] = (byte)n;
            System.arraycopy(bytes, offset, packet, 3, n);
            enqueue(packet);
            offset += n;
        }
    }

    private void enqueue(byte[] packet) {
        OutputStream out = output;
        if (closed || out == null) return;
        try {
            writer.execute(() -> {
                try { out.write(packet); }
                catch (IOException e) { discard(peer); }
            });
        } catch (RejectedExecutionException e) {
            // Never silently drop keystrokes in a potentially destructive command.
            if (!closed) { failure = "Termux 输入队列已满，已断开"; discard(peer); }
        }
    }

    private static void discard(Closeable fd) {
        if (fd != null) try { fd.close(); } catch (IOException ignored) {}
    }

    @Override public void close() {
        closed = true;
        output = null;
        discard(listener);
        discard(peer);
        writer.shutdownNow();
    }
}
