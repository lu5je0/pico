"""Run python3 desktop/tests/ssh_cli.py [pico] with AsyncSSH and OpenSSH installed.

Only loopback connections, temporary keys and a disposable terminfo directory.
The test server never executes a client-supplied command.
"""
import asyncio
import os
import pty
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import asyncssh

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else ROOT / "dist/pico"
SCRIPT = (ROOT / "server/assets/relay/terminfo.sh").read_bytes()


async def check(home):
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    key = asyncssh.generate_private_key("ssh-ed25519")
    key.write_private_key(home / "id")
    (home / "id").chmod(0o600)
    events = []
    deny = False

    class Host(asyncssh.SSHServer):
        def connection_made(self, conn):
            events.append("login")

        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, user, offered):
            return user == "fixture" and offered == key.convert_to_public()

    class Proxy(Host):
        def connection_requested(self, dest, port, *_):
            return dest == "127.0.0.1" and port == target.get_port()

    async def session(p):
        if p.command == 'sh -s':
            events.append("probe")
            if await p.stdin.read() != SCRIPT or deny:
                p.exit(1)
                return
            result = subprocess.run(["/bin/sh", "-s"], input=SCRIPT, capture_output=True,
                                    env={"HOME": str(home), "PATH": os.environ["PATH"]}, timeout=4)
            p.stdout.write(result.stdout)
            p.exit(result.returncode)
        else:
            events.append((p.get_terminal_type(), p.command))
            if p.command == "copy":
                p.stdout.write(await p.stdin.read())
            p.exit(17)

    async def serve(cls):
        return await asyncssh.create_server(cls, "127.0.0.1", 0, server_host_keys=[host_key],
                                            config=None, process_factory=session, encoding=None)

    async with await serve(Host) as target, await serve(Proxy) as gateway:
        config = home / "ssh_config"
        config.write_text(f"""Host destination
  Port {target.get_port()}
Host gateway
  Port {gateway.get_port()}
Host *
  HostName 127.0.0.1
  User fixture
  IdentityFile "{home}/id"
  IdentitiesOnly yes
  IdentityAgent none
  UserKnownHostsFile "{home}/known"
  GlobalKnownHostsFile /dev/null
  StrictHostKeyChecking yes
  BatchMode yes
""")
        (home / "known").write_bytes(b"".join(
            f"[127.0.0.1]:{s.get_port()} ".encode() + host_key.export_public_key()
            for s in (target, gateway)))

        async def run(*args, data=b"", terminal=False):
            events.clear()
            master, slave = pty.openpty() if terminal else (None, None)
            try:
                p = await asyncio.create_subprocess_exec(
                    str(BINARY), "ssh", "-F", str(config), *args,
                    stdin=slave if terminal else asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
                out, err = await asyncio.wait_for(p.communicate(None if terminal else data), 12)
                assert p.returncode == 17 and out == data, (p.returncode, out, err, events)
            finally:
                if terminal:
                    os.close(slave)
                    os.close(master)

        await run("destination", terminal=True)
        assert events == ["login", "probe", ("xterm-pico", None)], events
        await run("-tt", "-J", "gateway", "destination", "top")
        assert events == ["login", "login", "probe", ("xterm-pico", "top")], events
        deny = True
        await run("-tt", "destination")
        assert events == ["login", "probe", ("xterm-256color", None)], events
        await run("destination", "copy", data=b"stdin\x00preserved\n")
        assert events == ["login", (None, "copy")], events
        print("PASS SSH config, single login, jump, TERM, denied probe, binary stdin and exit status")


if __name__ == "__main__":
    if not all(shutil.which(name) for name in ("ssh", "tic", "infocmp")):
        raise SystemExit("requires ssh, tic and infocmp")
    with tempfile.TemporaryDirectory(prefix="pico-cli-") as path:
        asyncio.run(check(Path(path)))
