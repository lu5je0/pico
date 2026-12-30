package io.pico.android;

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
    private enum Mode { BASIC, ORDINARY, JUMP, RESUME, MISSING_RESUME, CANCEL }
    private static final String ID = "0123456789abcdef".repeat(2);
    private final CountDownLatch connected = new CountDownLatch(1);
    private final CountDownLatch ended = new CountDownLatch(1);
    private final StringBuilder received = new StringBuilder();
    private final Map<Integer, byte[]> pins;
    private final Set<Integer> verified = ConcurrentHashMap.newKeySet();
    private volatile String reason;
    private final Mode mode;
    private final Ssh.Host credentials;
    private volatile int probes, logins;

    private SshTest(Map<Integer, byte[]> pins) {
        this(pins, Mode.BASIC, null);
    }

    private SshTest(Map<Integer, byte[]> pins, Mode mode, Ssh.Host credentials) {
        this.pins = pins;
        this.mode = mode;
        this.credentials = credentials;
    }

    @Override public byte[] terminfoScript() {
        return (mode==Mode.ORDINARY?"term-ok\n":"term-denied\n").getBytes(StandardCharsets.US_ASCII);
    }

    @Override public boolean resuming() {
        return mode == Mode.RESUME || mode == Mode.MISSING_RESUME;
    }

    @Override public String prepareRelay(Ssh.Remote remote) throws Exception {
        if (mode == Mode.BASIC) return null;
        if (++probes != 1 || verified.size() != 1 || logins != 0)
            throw new IllegalStateException("expected one gateway login before probing");
        if (!remote.exec("uname -sm", new byte[0]).equals("Linux x86_64"))
            throw new IllegalStateException("unexpected platform probe");
        boolean ready = mode == Mode.JUMP || mode == Mode.RESUME;
        String probe = ready ? "probe-ready\n" : "probe-missing\n";
        String result = remote.exec("sh -s", probe.getBytes(StandardCharsets.UTF_8));
        if (!result.equals(ready ? "RELAY_READY" : "RELAY_INSTALL"))
            throw new IllegalStateException("unexpected relay status");
        return ready ? ID : null;
    }

    @Override public Ssh.Host targetCredentials(Ssh.Host endpoint) {
        if (mode == Mode.BASIC) return endpoint;
        logins++;
        if (probes != 1 || (mode != Mode.ORDINARY && mode != Mode.CANCEL))
            throw new IllegalStateException("unexpected target credentials request");
        return credentials;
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
                if (!ended.await(10, TimeUnit.SECONDS) || reason == null || !reason.contains(rejected)
                        || connected.getCount() == 0 || transport.exitedNormally()) {
                    throw new AssertionError("expected rejection " + rejected + ", got " + reason);
                }
                checkRoute();
                return;
            }
            if (!connected.await(10, TimeUnit.SECONDS)) throw new AssertionError(mode + ": " + reason);
            if (!verified.equals(pins.keySet())) throw new AssertionError("not all endpoints verified");
            expect(mode==Mode.ORDINARY?"xterm-pico 83x25":"xterm-256color 83x25");
            var files=transport.pasteChannel(mode==Mode.JUMP||mode==Mode.RESUME?ID:null);
            try {
                var in=files.getInputStream();
                var out=files.getOutputStream();
                files.connect(5000);
                out.write("file".getBytes(StandardCharsets.US_ASCII));
                out.flush();
                if(!"echo:file".equals(new String(in.readNBytes(9),StandardCharsets.US_ASCII)))
                    throw new AssertionError("wrong paste channel");
            } finally { files.disconnect(); }
            transport.send("hello 中文\003\033[A".getBytes(StandardCharsets.UTF_8));
            expect("echo:hello 中文\003\033[A");
            transport.resize(106, 37);
            expect("resize:106x37");
            transport.send("after-resize".getBytes(StandardCharsets.UTF_8));
            expect("echo:after-resize");
            if (mode == Mode.RESUME && !transport.endRelay(ID))
                throw new AssertionError("could not end gateway session");
        }
        if (!ended.await(4, TimeUnit.SECONDS)) throw new AssertionError("close did not complete");
        checkRoute();
    }

    private void remoteExit(Ssh.Host target, Ssh.Host jump, String command, boolean normal) throws Exception {
        try (Ssh transport = new Ssh(this)) {
            transport.connect(target, jump, 83, 25);
            expect(mode==Mode.ORDINARY?"xterm-pico 83x25":"xterm-256color 83x25");
            transport.send(command.getBytes(StandardCharsets.US_ASCII));
            if (!ended.await(5, TimeUnit.SECONDS) || transport.exitedNormally() != normal)
                throw new AssertionError(mode + " " + command + " unexpected end: " + reason);
            boolean finished=mode==Mode.JUMP&&(command.equals("exit-0")||command.equals("exit-4"));
            if((transport.relayResult()==Ssh.RelayResult.FINISHED)!=finished)
                throw new AssertionError("incorrect persistent exit classification: "+command);
        }
        checkRoute();
    }

    private void checkRoute() {
        if (mode == Mode.BASIC) return;
        int expectedLogins = mode == Mode.ORDINARY || mode == Mode.CANCEL ? 1 : 0;
        if (probes != 1 || logins != expectedLogins || !verified.equals(pins.keySet()))
            throw new AssertionError(mode + ": probes=" + probes + " credentials=" + logins + " endpoints=" + verified);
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
        if (args.length > 5 && args[5].equals("relay")) {
            Map<Integer, byte[]> firstHop = Map.of(bridge, gateway);
            // The real app initially passes just the address. Only the ordinary
            // direct-tcpip path should request the phone's encrypted target key.
            Ssh.Host address = new Ssh.Host("127.0.0.1", port, "test", null, null, null);
            new SshTest(Map.of(port, host, bridge, gateway), Mode.ORDINARY, target).run(address, jump, null);
            new SshTest(firstHop, Mode.JUMP, null).run(address, jump, null);
            new SshTest(firstHop, Mode.RESUME, null).run(address, jump, null);
            new SshTest(firstHop, Mode.MISSING_RESUME, null).run(address, jump, "无法恢复");
            new SshTest(firstHop, Mode.CANCEL, null).run(address, jump, "已取消连接");
            for (Ssh.Host invalid : new Ssh.Host[]{
                    new Ssh.Host("bad;host", port, "test", null, null, null),
                    new Ssh.Host("-option", port, "test", null, null, null),
                    new Ssh.Host("127.0.0.1", port, "$user", null, null, null),
                    new Ssh.Host("127.0.0.1", 65536, "test", null, null, null)}) {
                new SshTest(firstHop, Mode.JUMP, null).run(invalid, jump, "标准主机名和用户名");
            }
            return;
        }
        new SshTest(Map.of(port, host)).run(target, null, null);
        new SshTest(Map.of(port, host)).run(password, null, null);
        new SshTest(Map.of(port, host, bridge, gateway)).run(target, jump, null);
        new SshTest(Map.of(port, gateway)).run(target, null, "指纹");
        new SshTest(Map.of(port, host, bridge, host)).run(target, jump, "跳板机");
        new SshTest(Map.of(port, gateway, bridge, gateway)).run(target, jump, "目标服务器");
        new SshTest(Map.of(port, host)).run(new Ssh.Host("127.0.0.1", port, "test", "wrong", null, null), null, "认证失败");
        new SshTest(Map.of(port, host)).remoteExit(password, null, "exit-0", true);
        new SshTest(Map.of(port, host)).remoteExit(password, null, "eof-then-exit", true);
        new SshTest(Map.of(port, host)).remoteExit(password, null, "exit-7", false);
        new SshTest(Map.of(port, host)).remoteExit(password, null, "drop-transport", false);
        new SshTest(Map.of(port, host, bridge, gateway)).remoteExit(target, jump, "exit-0", true);
        for (String command : new String[]{"exit-0", "exit-3", "exit-4", "drop-transport"}) {
            new SshTest(Map.of(bridge, gateway), Mode.JUMP, null)
                    .remoteExit(target, jump, command, command.equals("exit-0"));
        }
        System.out.println("Normal exit OK: direct, forwarded, persistent, delayed status and interrupted sessions");
        System.out.println("SSH loopback OK: Ed25519, password, jump, PTY, resize, I/O, rejection and close");
    }
}
