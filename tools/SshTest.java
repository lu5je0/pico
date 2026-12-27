import dev.relay.ssh.Ssh;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import java.util.Base64;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

public final class SshTest implements Ssh.Listener {
    private final CountDownLatch connected = new CountDownLatch(1);
    private final CountDownLatch ended = new CountDownLatch(1);
    private final StringBuilder received = new StringBuilder();
    private final Map<Integer, byte[]> pins;
    private final Set<Integer> verified = ConcurrentHashMap.newKeySet();
    private volatile String reason;

    private SshTest(Map<Integer, byte[]> pins) {
        this.pins = pins;
    }

    public boolean verify(String host, int port, String algorithm, byte[] key) {
        if (!"127.0.0.1".equals(host) || !"ssh-ed25519".equals(algorithm)) return false;
        if (!Arrays.equals(key, pins.get(port))) return false;
        verified.add(port);
        return true;
    }

    public void connected() { connected.countDown(); }
    public void data(byte[] data) {
        synchronized (received) {
            received.append(new String(data, StandardCharsets.UTF_8));
            received.notifyAll();
        }
    }
    public void ended(String reason) {
        this.reason = reason;
        ended.countDown();
    }

    private void expect(String fragment) throws Exception {
        long deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5);
        synchronized (received) {
            while (received.indexOf(fragment) == -1 && System.nanoTime() < deadline) received.wait(100);
            if (received.indexOf(fragment) == -1) throw new AssertionError("missing " + fragment + " got " + received + ", " + reason);
        }
    }

    private void run(Ssh.Host target, Ssh.Host jump, String rejected) throws Exception {
        try (Ssh transport = new Ssh(this)) {
            transport.connect(target, jump, 83, 25);
            if (rejected != null) {
                if (!ended.await(10, TimeUnit.SECONDS) || !reason.contains(rejected) || connected.getCount() == 0) {
                    throw new AssertionError("expected rejection " + rejected + ", got " + reason);
                }
                return;
            }
            if (!connected.await(10, TimeUnit.SECONDS)) throw new AssertionError(reason);
            if (!verified.equals(pins.keySet())) throw new AssertionError("not all endpoints verified");
            expect("xterm-256color 83x25");
            transport.send("hello 中文\003\033[A".getBytes(StandardCharsets.UTF_8));
            expect("echo:hello 中文\003\033[A");
            transport.resize(106, 37);
            expect("resize:106x37");
            transport.send("after-resize".getBytes(StandardCharsets.UTF_8));
            expect("echo:after-resize");
        }
        if (!ended.await(4, TimeUnit.SECONDS)) throw new AssertionError("close did not complete");
    }

    public static void main(String[] args) throws Exception {
        int port = Integer.parseInt(args[0]);
        int bridge = Integer.parseInt(args[1]);
        byte[] host = Base64.getDecoder().decode(args[2]);
        byte[] gateway = Base64.getDecoder().decode(args[3]);
        byte[] privateKey = Files.readAllBytes(Path.of(args[4]));
        Ssh.Host target = new Ssh.Host("127.0.0.1", port, "test", null, privateKey, "fixture");
        Ssh.Host password = new Ssh.Host("127.0.0.1", port, "test", "fixture", null, null);
        Ssh.Host jump = new Ssh.Host("127.0.0.1", bridge, "test", "fixture", null, null);
        new SshTest(Map.of(port, host)).run(target, null, null);
        new SshTest(Map.of(port, host)).run(password, null, null);
        new SshTest(Map.of(port, host, bridge, gateway)).run(target, jump, null);
        new SshTest(Map.of(port, gateway)).run(target, null, "指纹");
        new SshTest(Map.of(port, host, bridge, host)).run(target, jump, "跳板机");
        new SshTest(Map.of(port, gateway, bridge, gateway)).run(target, jump, "目标服务器");
        new SshTest(Map.of(port, host)).run(new Ssh.Host("127.0.0.1", port, "test", "wrong", null, null), null, "认证失败");
        System.out.println("SSH loopback OK: Ed25519, password, jump, PTY, resize, I/O, rejection and close");
    }
}
