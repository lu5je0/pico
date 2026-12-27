"""Exercise the SSH installer in temporary homes, never using the host systemd manager."""
import base64
import concurrent.futures
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

RELAY = Path(__file__).resolve().parents[1] / "assets" / "relay"
SCRIPT = (RELAY / "install.sh").read_bytes()
UNIT = (RELAY / "relay-ssh.service").read_bytes()
NAME = "relay-ssh.service"


class RelayInstall(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not shutil.which("cc"):
            raise unittest.SkipTest("A C compiler is needed for the self-contained test fixture")
        tmp = tempfile.TemporaryDirectory(prefix="relay-fixture-")
        cls.addClassCleanup(tmp.cleanup)
        program = Path(tmp.name) / "fake-relay"
        # A real host ELF with a deterministic status hook, not a live daemon.
        source = r"""
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "status")) {
        puts("OK");
        return getenv("STATUS_FAIL") != NULL;
    }
    puts("Relay SSH managed file: relay-server v1");
    return 1;
}
"""
        subprocess.run(["cc", "-x", "c", "-", "-o", program], input=source, text=True, check=True)
        cls.binary = program.read_bytes()

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="relay installer ")
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.bin = self.home / ".local/bin/relay-server"
        self.unit = self.home / ".config/systemd/user" / NAME
        self.calls = self.home / "calls"
        tools = self.home / "tools"
        tools.mkdir()
        self.env = {"HOME": str(self.home), "PATH": str(tools), "XDG_RUNTIME_DIR": str(self.home / "run")}
        # Do not inherit PATH. Even a broken fake systemctl must never reach real systemd.
        for dep in "uname id base64 od tr grep mktemp mkdir chmod mv rm sha256sum flock".split():
            path = shutil.which(dep)
            if path:
                (tools / dep).symlink_to(path)
        fake = tools / "systemctl"
        fake.write_text("""#!/bin/sh
test "$1" = --user || exit 80
shift
printf '%s\\n' "$*" >> "$HOME/calls"
case "$1" in
    show)
        case "$3" in
            Version) test -z "$MANAGER_FAIL" ;;
            FragmentPath)
                if test -n "$FRAGMENT"; then printf '%s\\n' "$FRAGMENT"
                elif test -f "$HOME/loaded"; then printf '%s\\n' "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/relay-ssh.service"
                fi ;;
            NeedDaemonReload) printf 'no\\n' ;;
            *) exit 84 ;;
        esac ;;
    daemon-reload) test -z "$RELOAD_FAIL" && : > "$HOME/loaded" ;;
    is-enabled) test -f "$HOME/enabled" ;;
    is-active) test -f "$HOME/active" ;;
    enable) : > "$HOME/enabled"; test "$2" != --now || : > "$HOME/active" ;;
    start) : > "$HOME/active" ;;
    *) exit 83 ;;
esac
""")
        fake.chmod(0o700)
        delay = tools / "sleep"
        delay.write_text("#!/bin/sh\nexit 0\n")
        delay.chmod(0o700)

    def install(self, program=None, unit=UNIT, success=True, **env):
        payload = SCRIPT.replace(b"__RELAY_PROGRAM_B64__", base64.b64encode(
            self.binary if program is None else program)).replace(b"__RELAY_UNIT_B64__", base64.b64encode(unit))
        done = subprocess.run(["/bin/sh", "-s"], input=payload, env={**self.env, **env},
                              cwd=self.home, capture_output=True, timeout=15)
        if success:
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(done.stdout.splitlines(), [b"RELAY_READY"])
        else:
            self.assertNotEqual(done.returncode, 0)
            self.assertNotIn(b"RELAY_READY", done.stdout)
        return done

    def test_read_only_probe(self):
        digest = hashlib.sha256(self.binary).hexdigest()
        template = (RELAY / "probe.sh").read_text()
        def probe(script, **env):
            result = subprocess.run(["/bin/sh", "-s"], input=script, env={**self.env, **env},
                                    cwd=self.home, capture_output=True, text=True, check=True, timeout=5)
            return result.stdout.strip()
        current = template.replace("__RELAY_SHA256__", digest)
        self.assertEqual(probe(current), "RELAY_INSTALL")
        self.assertFalse(self.bin.parent.exists())
        self.bin.parent.mkdir(parents=True)
        self.bin.write_bytes(self.binary)
        self.bin.chmod(0o700)
        self.assertEqual(probe(current), "RELAY_READY")
        self.assertEqual(probe(current, STATUS_FAIL="1"), "RELAY_INSTALL")
        legacy = template.replace("9692e739dfb4760495fbc508afa341a75ed5ddf1f8ae6bfa2ee07b9b01165b6d", digest)
        self.assertEqual(probe(legacy), "RELAY_DIRECT")
        self.bin.write_bytes(b"#!/bin/sh\n: > \"$HOME/ran\"\n")
        self.assertEqual(probe(current), "RELAY_INSTALL")
        self.assertFalse((self.home / "ran").exists())
        self.assertFalse(self.calls.exists())

    def test_install_and_repeat(self):
        self.install()
        self.assertEqual(self.bin.read_bytes(), self.binary)
        self.assertEqual(self.bin.stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.unit.read_bytes(), b"# relay-server-sha256=" +
                         hashlib.sha256(self.binary).hexdigest().encode() + b"\n" + UNIT)
        self.assertIn("ExecStart=%h/.local/bin/relay-server serve", self.unit.read_text())
        originals = [f.stat().st_ino for f in (self.bin, self.unit)]
        self.install()
        self.assertEqual(originals, [f.stat().st_ino for f in (self.bin, self.unit)])
        calls = self.calls.read_text().splitlines()
        self.assertEqual(calls.count("daemon-reload"), 1)
        self.assertEqual(calls.count("enable --now " + NAME), 1)
        self.assertEqual(list(self.bin.parent.iterdir()), [self.bin])
        self.assertEqual(list(self.unit.parent.iterdir()), [self.unit])

    def test_custom_config_home(self):
        config = self.home / "xdg config"
        unit = config / "systemd/user" / NAME
        self.install(XDG_CONFIG_HOME=str(config) + "/")
        self.install(XDG_CONFIG_HOME=str(config))
        self.assertFalse(self.unit.exists())
        self.assertTrue(unit.read_bytes().endswith(UNIT))
        self.assertEqual(self.bin.read_bytes(), self.binary)
        self.assertEqual(self.calls.read_text().count("enable --now"), 1)

    def test_invalid_config_home(self):
        self.install(XDG_CONFIG_HOME="relative")
        self.install(XDG_CONFIG_HOME="")
        self.assertFalse((self.home / "relative").exists())
        self.assertTrue(self.unit.exists())

    def test_live_update_never_restarts(self):
        self.install()
        upgraded = self.binary + b"test second version" * 25000
        with self.bin.open("rb") as old:
            self.install(program=upgraded)
            self.assertEqual(old.read(), self.binary)
        self.assertEqual(self.bin.read_bytes(), upgraded)
        calls = self.calls.read_text().splitlines()
        self.assertEqual(calls.count("enable --now " + NAME), 1)
        self.assertFalse(any(c.startswith(("start ", "restart ", "stop ")) for c in calls))

    def test_stopped_service(self):
        self.install()
        (self.home / "active").unlink()
        self.install()
        self.assertIn("start " + NAME, self.calls.read_text().splitlines())

    def test_unknown_files_never_run(self):
        payload = b"#!/bin/sh\n: > \"$HOME/foreign-command\"\n"
        for target in (self.unit, self.bin):
            with self.subTest(target=target):
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(payload)
                target.chmod(0o755)
                self.install(success=False)
                self.assertFalse((self.home / "foreign-command").exists())
                self.assertEqual(target.read_bytes(), payload)
                target.unlink()

    def test_symlinks_and_foreign_fragment(self):
        for path in (self.bin, self.unit):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to(self.home / "unrelated")
            self.install(success=False)
            self.assertTrue(path.is_symlink())
            path.unlink()
        self.install(FRAGMENT="/other/relay-ssh.service", success=False)
        self.assertFalse(self.bin.exists())

    def test_malformed_payload_and_wrong_architecture(self):
        self.install(program=b"not a binary", success=False)
        self.install(program=self.binary[:18] + b"ZZ" + self.binary[20:], success=False)
        self.install(unit=b"unrelated", success=False)
        self.assertFalse(self.bin.exists())
        self.assertFalse(self.unit.exists())

    def test_modified_program_is_preserved(self):
        self.install()
        self.bin.write_bytes(self.binary + b"unmanaged")
        self.install(success=False)
        self.assertTrue(self.bin.read_bytes().endswith(b"unmanaged"))

    def test_manager_or_readiness_failure(self):
        self.install(success=False, MANAGER_FAIL="1")
        self.assertFalse(self.bin.exists())
        self.install(success=False, STATUS_FAIL="1")
        self.install()

    def test_retries_after_unit_reload_failed(self):
        self.install(success=False, RELOAD_FAIL="1")
        self.assertFalse((self.home / "active").exists())
        self.install()
        self.assertTrue((self.home / "active").exists())

    def test_simultaneous_connections(self):
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
            jobs = [pool.submit(self.install) for _ in range(3)]
            for result in jobs:
                result.result()
        self.assertEqual(self.bin.read_bytes(), self.binary)
        self.assertEqual(self.calls.read_text().count("enable --now"), 1)


if __name__ == "__main__":
    unittest.main()
