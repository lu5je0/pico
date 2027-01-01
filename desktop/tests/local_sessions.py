#!/usr/bin/env python3
"""Exercise the built Linux/macOS pico binary using private, real PTYs.

Run from the checkout with python3 desktop/tests/local_sessions.py [path/to/pico].
No SSH, login files, GUI, third-party modules or live pico runtime are used.
"""
import argparse
from contextlib import ExitStack
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import secrets
import select
import shlex
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time


# The test shell deliberately never executes input. Its pid, memory and working
# directory must survive loss of the last client and a resume from a different cwd.
SHELL = r'''
import os, signal, tty
from pathlib import Path

signal.alarm(60)  # Bound orphan lifetime even if the test runner is interrupted.
tty.setraw(0)
base = Path(__file__).parent
pid = os.getpid()
if not os.isatty(1) or os.getenv('TERM_PROGRAM') != 'pico':
    raise SystemExit(71)
(base / ("child-" + str(pid))).write_text(str(Path.cwd()), encoding="utf-8")
os.write(1, f"READY:{pid}!".encode())
count = 0
while True:
    key = os.read(0, 1)
    if not key:
        break
    count += 1
    if key == b"s":
        # Erase the banner so replaying an unfiltered byte log fails this test.
        os.write(1, b"\x1b[2J\x1b[H\x1b[38;2;17;91;183mTINT\x1b[0m"
                    b"\x1b[5;11H\x1b[6 q\x1b[?25l")
    else:
        w, h = os.get_terminal_size(0)
        os.write(1, f"{pid}/{count}/{key.decode()}/{w}x{h}!".encode())
'''

CURSOR = b'\x1b[5;11H\x1b[6 q\x1b[?25l'
RGB = re.compile(rb'\x1b\[(?:[0-9;:]*[;:])?38(?:;2;17;91;183|:2:(?:0?:)?17:91:183)mTINT')
TIMEOUT = 6


def check(condition, reason):
    if not condition:
        raise AssertionError(reason)


def viewport(cols, rows, owner):
    return f'\x1b]777;PawSSH;size;{cols};{rows};{int(owner)}\x07'.encode()


def resize(fd, cols, rows):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 10 * cols, 20 * rows))


class Client:
    def __init__(self, command, env, cwd, size):
        self.master, slave = pty.openpty()
        self.pending = b""
        try:
            resize(slave, *size)
            self.proc = subprocess.Popen(
                command, cwd=cwd, env=env, start_new_session=True,
                stdin=slave, stdout=slave, stderr=slave,
            )
        except BaseException:
            os.close(self.master)
            raise
        finally:
            os.close(slave)

    def until(self, marker):
        end = time.monotonic() + TIMEOUT
        while marker not in self.pending:
            remaining = end - time.monotonic()
            if remaining <= 0 or not select.select([self.master], [], [], remaining)[0]:
                break
            try:
                data = os.read(self.master, 65536)
            except OSError as err:
                if err.errno != errno.EIO:
                    raise
                break  # Linux PTY hangup, equivalent to EOF on macOS.
            if not data:
                break
            self.pending += data
            check(len(self.pending) <= 262144, "unexpectedly large PTY response")
        check(marker in self.pending, f"missing PTY marker {marker!r}, exit={self.proc.poll()}")
        before, _, self.pending = self.pending.partition(marker)
        return before + marker

    def resize(self, cols, rows):
        resize(self.master, cols, rows)
        self.proc.send_signal(signal.SIGWINCH)

    def close(self):
        if self.master is not None:
            os.close(self.master)
            self.master = None
        try:
            self.proc.wait(timeout=TIMEOUT)
        except subprocess.TimeoutExpired:
            # Only ever signal the direct child created by this object.
            self.proc.kill()
            self.proc.wait()
            raise


class Runtime:
    def __init__(self, binary, root, stack):
        self.root, self.stack = root, stack
        self.command = [binary, "--local-server"]
        self.ids = set()
        self.cwd = root / "launch dir"
        self.other_cwd = root / "second dir"
        self.socket = root / "run/pico-local/server.sock"
        for path in (self.cwd, self.other_cwd, root / "home", root / "run", root / "tmp"):
            path.mkdir(mode=0o700)
        script = root / "fixture.py"
        script.write_text(SHELL, encoding="utf-8")
        shell = root / "shell"
        shell.write_text(f"#!/bin/sh\nexec {shlex.quote(sys.executable)} -IS "
                         f"{shlex.quote(str(script))}\n", encoding="utf-8")
        shell.chmod(0o700)
        # Use an allowlist: never inherit the user's runtime, config overrides,
        # DISPLAY, session bus, agent socket, terminal multiplexers or shell.
        self.env = dict(HOME=str(root / "home"), SHELL=str(shell), PATH="/usr/bin:/bin",
                        XDG_RUNTIME_DIR=str(root / "run"), TMPDIR=str(root / "tmp"),
                        TERM="xterm-256color", PAWSSH_VIEWPORT="1")

    def run(self, *args):
        result = subprocess.run(self.command + list(args), env=self.env, cwd=self.root,
                                stdin=subprocess.DEVNULL, capture_output=True, timeout=TIMEOUT)
        check(result.returncode == 0, f"local {args[0]} failed with code {result.returncode}")
        return result.stdout

    def sessions(self):
        raw = self.run("list", "--json")
        check(b"TINT" not in raw and b"READY:" not in raw, "list leaked terminal contents")
        listing = json.loads(raw)
        check(listing["version"] == 1, "unexpected session protocol")
        rows = {item["id"]: item for item in listing["sessions"]}
        check(len(rows) == len(listing["sessions"]), "duplicate session id")
        check(rows.keys() <= self.ids, "refusing to operate on an unrelated session")
        return rows

    def wait_for(self, key, clients, size=None):
        end = time.monotonic() + TIMEOUT
        while time.monotonic() < end:
            row = self.sessions().get(key)
            if clients is None and row is None:
                return
            if row and row["clients"] == clients:
                if not size or (row["cols"], row["rows"]) == size:
                    return row
            time.sleep(.03)
        raise AssertionError(f"expected clients={clients}, size={size}")

    def client(self, verb, key, size=(80, 24), cwd=None):
        client = Client(self.command + [verb, key], self.env, cwd or self.root, size)
        self.stack.callback(client.close)
        return client

    def missing(self, key):
        first = self.sessions()
        markers = set(self.root.glob("child-*"))
        client = self.client("resume", key)
        check(client.proc.wait(timeout=TIMEOUT) != 0, "resumed a missing session")
        check(self.sessions().keys() == first.keys(), "resume created a session")
        check(set(self.root.glob("child-*")) == markers, "resume launched a new shell")

    def spawn(self, cwd=None):
        key = secrets.token_hex(16)
        self.ids.add(key)
        cwd = cwd or self.cwd
        client = self.client("attach", key, cwd=cwd)
        ready = client.until(b"!")
        check(viewport(80, 24, True) in ready, "missing owner notification")
        row = self.wait_for(key, 1, (80, 24))
        pid = row["pid"]
        check(self.socket.is_socket(), "daemon outside the isolated runtime")
        marker = self.root / f"child-{pid}"
        check(marker.is_file(), "fixture shell not found")
        check(marker.read_text(encoding="utf-8") == str(cwd.resolve()), "incorrect shell cwd")
        check(f"READY:{pid}!".encode() in ready, "list returned the wrong shell PID")
        return key, client, pid

    def stop_all(self):
        # Never issue an unscoped stop before proving the socket and every
        # advertised shell belong to this fixture.
        if not self.socket.is_socket():
            return
        rows = self.sessions()
        for row in rows.values():
            check((self.root / f"child-{row['pid']}").is_file(), "foreign server PID")
        if rows:
            self.run("stop", "--all")


def test(runtime):
    check(not runtime.sessions() and not runtime.socket.exists(), "list started a daemon")
    runtime.missing(secrets.token_hex(16))
    check(not runtime.socket.exists(), "missing resume started a daemon")
    print("PASS read-only discovery and missing resume")

    # Independent CLI processes race to launch one listener. No client
    # should need to sleep and poll for the socket or start a second server.
    keys = [secrets.token_hex(16) for _ in range(6)]
    runtime.ids.update(keys)
    clients = [runtime.client("attach", key) for key in keys]
    for client in clients:
        client.until(b"!")
    rows = runtime.sessions()
    check(rows.keys() == set(keys), "concurrent cold launches lost sessions")
    check(len({row["pid"] for row in rows.values()}) == len(keys), "duplicate shell")
    runtime.stop_all()
    for client in clients:
        check(client.proc.wait(timeout=TIMEOUT) == 0, "concurrent client did not exit")
    print("PASS concurrent cold launches share one listener")

    key, initial, pid = runtime.spawn()
    os.write(initial.master, b"s")
    initial.until(CURSOR)
    initial.close()
    runtime.wait_for(key, 0)

    a = runtime.client("resume", key)
    replay = a.until(CURSOR)
    check(RGB.search(replay) and b"READY:" not in replay, "color or erased screen lost on resume")
    check(runtime.wait_for(key, 1)["pid"] == pid, "resume replaced the shell")
    print("PASS cold start, cwd, PTY hangup, color and cursor snapshot")

    b = runtime.client("resume", key, (52, 18))
    check(viewport(80, 24, False) in b.until(CURSOR), "viewer stole the initial size")
    runtime.wait_for(key, 2, (80, 24))
    for count, (writer, char, size) in enumerate(
        ((a, "a", (80, 24)), (b, "b", (52, 18)), (a, "c", (80, 24))), start=2
    ):
        os.write(writer.master, char.encode())
        cols, rows = size
        # The *shell* samples its grid on input, before list can mask a race.
        marker = f"{pid}/{count}/{char}/{cols}x{rows}!".encode()
        for viewer in (a, b):
            received = viewer.until(marker)
            if count > 2:
                check(viewport(cols, rows, viewer is writer) in received, "incorrect owner role")
        runtime.wait_for(key, 2, size)
    a.resize(92, 28)
    a.until(viewport(92, 28, True))
    b.until(viewport(92, 28, False))
    runtime.wait_for(key, 2, (92, 28))
    print("PASS shared input, last writer wins and resize notifications")

    runtime.run("stop", key[:8])
    for viewer in (a, b):
        check(viewer.proc.wait(timeout=TIMEOUT) == 0, "stop did not end a client cleanly")
    runtime.wait_for(key, None)
    runtime.missing(key)
    active, one, first_pid = runtime.spawn()
    # A daemon already running in another directory must honor each launch cwd.
    detached, two, second_pid = runtime.spawn(runtime.other_cwd)
    check(first_pid != second_pid, "independent local tabs shared a shell")
    two.close()
    runtime.wait_for(detached, 0)
    runtime.stop_all()
    check(one.proc.wait(timeout=TIMEOUT) == 0, "stop --all left a client running")
    runtime.wait_for(active, None)
    check(not runtime.sessions(), "stop --all left a detached session")
    print("PASS prefix stop, no resurrection and stop --all")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=Path(__file__).resolve().parents[2] / "dist/pico")
    args = parser.parse_args()
    if not (args.binary.is_file() and os.access(args.binary, os.X_OK)):
        parser.error("build the desktop client first or specify its path")
    # Keep the UNIX socket short even on macOS (/tmp resolves to /private/tmp).
    with tempfile.TemporaryDirectory(prefix="pico.", dir="/tmp") as temp, ExitStack() as stack:
        runtime = Runtime(args.binary.resolve(), Path(temp), stack)
        try:
            test(runtime)
        finally:
            runtime.stop_all()


if __name__ == "__main__":
    try:
        main()
    except (AssertionError, OSError, ValueError, KeyError, subprocess.TimeoutExpired) as err:
        # Keep host paths, subprocess arguments and unexpected server data private.
        print("FAIL", err if isinstance(err, AssertionError) else type(err).__name__, file=sys.stderr)
        sys.exit(1)
