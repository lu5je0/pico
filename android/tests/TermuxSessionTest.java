package io.pico.android;

import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.net.ConnectException;
import java.net.InetSocketAddress;
import java.net.Socket;
import java.net.SocketException;
import java.util.Arrays;
import java.util.Random;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;

import static java.nio.charset.StandardCharsets.US_ASCII;
import static java.nio.charset.StandardCharsets.UTF_8;

/** Real loopback sockets, with a host-JVM stand-in for the Termux PTY bridge. */
public final class TermuxSessionTest {
    private static final int WAIT_MS = 4000;

    private static void check(boolean ok, String reason) {
        if (!ok) throw new AssertionError(reason);
    }

    private static final class Task implements TermuxSession.Events, AutoCloseable {
        final TermuxSession session = new TermuxSession(this);
        final CountDownLatch launched = new CountDownLatch(1), ready = new CountDownLatch(1);
        final ByteArrayOutputStream terminal = new ByteArrayOutputStream();
        final FutureTask<Void> worker = new FutureTask<>(() -> session.run(101, 39, 1212, 858), null);
        int port, connections, endings;
        String secrets, error;
        boolean denyLaunch;

        void start() throws Exception {
            Thread thread = new Thread(worker, "test-termux-session");
            thread.setDaemon(true);
            thread.start();
            check(launched.await(WAIT_MS, TimeUnit.MILLISECONDS), "listener never started");
            check(port > 0 && secrets.matches("[0-9a-f]{128}"), "listener failed to launch: " + error);
        }

        @Override public void launch(int port, String stdin) {
            this.port = port;
            secrets = stdin;
            launched.countDown();
            if (denyLaunch) throw new SecurityException();
        }

        @Override public void connected() {
            connections++;
            ready.countDown();
        }

        @Override public void data(byte[] bytes) {
            check(connections == 1 && endings == 0, "data outside connected lifetime");
            terminal.writeBytes(bytes);
        }

        @Override public void ended(String error) {
            endings++;
            this.error = error;
            launched.countDown(); // Fail fast if loopback bind failed before launch().
        }

        Socket connect() throws IOException {
            Socket socket = new Socket();
            try {
                socket.connect(new InetSocketAddress("127.0.0.1", port), WAIT_MS);
                socket.setSoTimeout(WAIT_MS);
                return socket;
            } catch (IOException e) {
                socket.close();
                throw e;
            }
        }

        void listenerClosed() throws IOException {
            try (Socket unexpected = connect()) {
                check(!unexpected.isConnected(), "temporary listener still accepts clients");
            } catch (ConnectException expected) { }
        }

        DataInputStream authenticate(Socket socket) throws IOException {
            OutputStream out = socket.getOutputStream();
            byte[] hello = secrets.substring(0, 64).getBytes(US_ASCII);
            out.write(hello, 0, 17);
            out.write(hello, 17, hello.length - 17);
            DataInputStream in = new DataInputStream(socket.getInputStream());
            check(Arrays.equals(in.readNBytes(64), secrets.substring(64).getBytes(US_ASCII)),
                    "incorrect server proof");
            expectSize(in, 101, 39, 1212, 858);
            check(ready.getCount() == 1 && terminal.size() == 0, "connected before bridge ACK");
            listenerClosed();
            return in;
        }

        void finish() throws Exception {
            worker.get(WAIT_MS, TimeUnit.MILLISECONDS);
            listenerClosed();
        }

        @Override public void close() {
            session.close();
        }
    }

    private static void expectSize(DataInputStream in, int cols, int rows, int width, int height)
            throws IOException {
        check(in.readUnsignedByte() == 'R', "missing resize frame");
        for (int expected : new int[]{cols, rows, width, height})
            check(in.readUnsignedShort() == expected, "incorrect dimensions or byte order");
    }

    private static void expectInput(DataInputStream in, byte[] expected) throws IOException {
        byte[] received = new byte[expected.length];
        for (int offset = 0; offset < received.length; ) {
            check(in.readUnsignedByte() == 'D', "missing input frame");
            int n = in.readUnsignedShort();
            check(n > 0 && n <= received.length - offset, "invalid frame size");
            in.readFully(received, offset, n);
            offset += n;
        }
        check(Arrays.equals(received, expected), "input changed across frames");
    }

    private static void disconnected(Socket socket) throws IOException {
        try {
            check(socket.getInputStream().read() == -1, "unexpected bytes after rejection or close");
        } catch (SocketException reset) {
            // Closing with unread, unauthenticated bytes may produce TCP RST instead of FIN.
        }
    }

    private static void roundTrip() throws Exception {
        try (Task task = new Task()) {
            task.start();
            try (Socket wrong = task.connect()) {
                char last = task.secrets.charAt(63) == '0' ? '1' : '0';
                String wrongKey = task.secrets.substring(0, 63) + last;
                wrong.getOutputStream().write((wrongKey + "Kunauthorized").getBytes(US_ASCII));
                disconnected(wrong);
            }
            try (Socket stalled = task.connect(); Socket peer = task.connect()) {
                // The incomplete hello must time out without using up the real invitation.
                stalled.getOutputStream().write('a');
                DataInputStream in = task.authenticate(peer);
                disconnected(stalled);
                OutputStream out = peer.getOutputStream();
                out.write("K\u001b[32m就绪\u001b[m\r\n".getBytes(UTF_8));
                check(task.ready.await(WAIT_MS, TimeUnit.MILLISECONDS), "missing connected callback");
                byte[] keys = "中文\u0003\u001b[A\r".getBytes(UTF_8);
                byte[] large = new byte[2 * 65535 + 317];
                new Random(17).nextBytes(large);
                task.session.send(keys);
                task.session.resize(263, 97, 3156, 2134);
                task.session.send(new byte[0]);
                task.session.send(large);
                task.session.resize(0, -1, -5, 99999);
                expectInput(in, keys);
                expectSize(in, 263, 97, 3156, 2134);
                expectInput(in, large);
                expectSize(in, 1, 1, 0, 65535);

                out.write(large);
                peer.shutdownOutput();
                task.finish();
                disconnected(peer);
                ByteArrayOutputStream expected = new ByteArrayOutputStream();
                expected.writeBytes("\u001b[32m就绪\u001b[m\r\n".getBytes(UTF_8));
                expected.writeBytes(large);
                check(Arrays.equals(task.terminal.toByteArray(), expected.toByteArray()),
                        "lost output or leaked handshake/unauthenticated data");
                check(task.connections == 1 && task.endings == 1 && task.error == null, "unclean exit");
            }
        }
    }

    private static void failures() throws Exception {
        try (Task task = new Task()) {
            task.denyLaunch = true;
            task.start();
            task.finish();
            check(task.connections == 0 && task.endings == 1 && task.error != null, "permission failure");
        }
        try (Task task = new Task()) {
            task.start();
            try (Socket peer = task.connect()) {
                task.authenticate(peer);
                peer.getOutputStream().write('E');
                task.finish();
                disconnected(peer);
                check(task.connections == 0 && task.endings == 1 && task.error != null
                        && task.terminal.size() == 0, "invalid bridge ACK was accepted");
            }
        }
    }

    private enum Phase { ACCEPT, WAIT_ACK, CONNECTED }

    private static void cancel(Phase phase) throws Exception {
        try (Task task = new Task()) {
            task.start();
            try (Socket peer = phase == Phase.ACCEPT ? null : task.connect()) {
                if (peer != null) task.authenticate(peer);
                if (phase == Phase.CONNECTED) {
                    peer.getOutputStream().write('K');
                    check(task.ready.await(WAIT_MS, TimeUnit.MILLISECONDS), "connect timed out");
                }
                task.session.close();
                task.finish();
                if (peer != null) disconnected(peer);
                check(task.endings == 0 && task.terminal.size() == 0, "callback after cancel " + phase);
                check(task.connections == (phase == Phase.CONNECTED ? 1 : 0), "wrong phase " + phase);
            }
        }
    }

    public static void main(String[] args) throws Exception {
        roundTrip();
        failures();
        for (Phase phase : Phase.values()) cancel(phase);
        System.out.println("Termux authentication, framing, resize, exit and cancellation OK");
    }
}
