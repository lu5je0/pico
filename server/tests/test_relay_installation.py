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
UNIT = (RELAY / "pico-server.service").read_bytes()
NAME = "pico-server.service"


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
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc == 2 && !strcmp(argv[1], "status")) {
        puts("OK");
        return getenv("STATUS_FAIL") != NULL;
    }
    if (argc == 2 && !strcmp(argv[1], "color-status"))
        return access("legacy", F_OK) == 0 || getenv("COLOR_FAIL") != NULL;
    if (argc == 2 && !strcmp(argv[1], "resize-status"))
        return access("v130", F_OK) == 0 || getenv("RESIZE_FAIL") != NULL;
    if (argc == 2 && !strcmp(argv[1], "modes-status"))
        return access("v131", F_OK) == 0 || getenv("MODES_FAIL") != NULL;
    if (argc == 2 && !strcmp(argv[1], "utf8-status"))
        return access("v133", F_OK) == 0;
    if (argc == 2 && !strcmp(argv[1], "frames-status"))
        return access("v132", F_OK) == 0;
    if (argc == 3 && !strcmp(argv[1], "list") && !strcmp(argv[2], "--json")) {
        if (access("legacy", F_OK) == 0 || access("v121", F_OK) == 0 ||
            getenv("JSON_FAIL") || getenv("COLOR_FAIL"))
            return 1;
        puts("{\"version\":1,\"sessions\":[]}");
        return 0;
    }
    if (argc == 2 && !strcmp(argv[1], "list")) {
        const char *listing = getenv("LISTING");
        fputs(listing ? listing : "ID\tPID\tSTATE\tROWS\tCOLS\n", stdout);
        return getenv("LIST_FAIL") != NULL;
    }
    puts("pico managed file: pico-server v1");
    return 1;
}
"""
        subprocess.run(["cc", "-x", "c", "-", "-o", program], input=source, text=True, check=True)
        cls.binary = program.read_bytes()

    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="relay installer ")
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.bin = self.home / ".local/bin/pico-server"
        self.unit = self.home / ".config/systemd/user" / NAME
        self.calls = self.home / "calls"
        tools = self.home / "tools"
        tools.mkdir()
        self.env = {"TEST_PID": str(os.getpid()), "HOME": str(self.home), "PATH": str(tools), "XDG_RUNTIME_DIR": str(self.home / "run")}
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
            MainPID) if test -f "$HOME/old_process"; then echo "$TEST_PID"; fi ;;
            FragmentPath)
                if test "$5" = relay-ssh.service; then echo "$HOME/.config/systemd/user/relay-ssh.service"
                elif test -n "$FRAGMENT"; then printf '%s\\n' "$FRAGMENT"
                elif test -f "$HOME/loaded"; then printf '%s\\n' "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/pico-server.service"
                fi ;;
            NeedDaemonReload) printf 'no\\n' ;;
            *) exit 84 ;;
        esac ;;
    daemon-reload) test -z "$RELOAD_FAIL" && : > "$HOME/loaded" ;;
    is-enabled) test -f "$HOME/enabled" ;;
    is-active) test -f "$HOME/active" ;;
    disable)
        test "$2" = --now && test "$3" = relay-ssh.service || exit 86
        rm -f "$HOME/active" "$HOME/enabled" ;;
    enable) : > "$HOME/enabled"; test "$2" != --now || : > "$HOME/active" ;;
    start) : > "$HOME/active" ;;
    restart)
        test "$2" = pico-server.service || exit 85
        # A new client opening the same directory must be blocked here.
        if (exec 8<"$HOME/.local/bin"; flock -n 8); then exit 86; fi
        test -z "$RESTART_FAIL" || exit 87
        if test -z "$RESTART_STALE"; then rm -f "$HOME/old_process" "$HOME/legacy" "$HOME/v121" "$HOME/v130" "$HOME/v131" "$HOME/v132" "$HOME/v133"; fi ;;
    *) exit 83 ;;
esac
""")
        fake.chmod(0o700)
        delay = tools / "sleep"
        delay.write_text("#!/bin/sh\nexit 0\n")
        delay.chmod(0o700)

    def install(self, program=None, unit=UNIT, success=True, pending=False, **env):
        payload = SCRIPT.replace(b"__RELAY_PROGRAM_B64__", base64.b64encode(
            self.binary if program is None else program)).replace(b"__RELAY_UNIT_B64__", base64.b64encode(unit))
        done = subprocess.run(["/bin/sh", "-s"], input=payload, env={**self.env, **env},
                              cwd=self.home, capture_output=True, timeout=15)
        if success:
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertEqual(done.stdout.splitlines(), [b"RELAY_PENDING" if pending else b"RELAY_READY"])
        else:
            self.assertNotEqual(done.returncode, 0)
            self.assertNotIn(b"RELAY_READY", done.stdout)
        return done

    def test_legacy_path_migrates_only_when_idle_and_verified(self):
        old = self.bin.with_name("relay-server")
        unit = self.unit.with_name("relay-ssh.service")
        old.parent.mkdir(parents=True)
        unit.parent.mkdir(parents=True)
        old.write_bytes(self.binary + b"Relay SSH managed file: relay-server v1")
        old.chmod(0o700)
        digest = hashlib.sha256(old.read_bytes()).hexdigest()
        manifest = (f"# relay-server-sha256={digest}\n# Relay SSH managed unit v1\n"
                    "ExecStart=%h/.local/bin/relay-server serve\n")
        (self.home / "active").touch()
        probe = (RELAY / "probe.sh").read_text().replace("__RELAY_SHA256__", digest)
        result = subprocess.run(["/bin/sh", "-s"], input=probe, env=self.env, cwd=self.home,
                                capture_output=True, text=True, check=True, timeout=5)
        self.assertEqual(result.stdout.strip(), "OLD_RELAY_READY")
        unit.write_text(manifest.replace(digest, "0" * 64))
        self.install(success=False)
        unit.write_text(manifest)
        self.install(LISTING="busy", pending=True)
        self.assertTrue(old.exists() and unit.exists())
        self.assertFalse(self.bin.exists())
        self.assertNotIn("disable", self.calls.read_text())
        self.install()
        self.assertIn("disable --now relay-ssh.service", self.calls.read_text())
        self.assertFalse(old.exists() or unit.exists())
        self.assertTrue(self.bin.exists() and self.unit.exists())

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
        self.assertEqual(probe(current, COLOR_FAIL="1"), "RELAY_LEGACY")
        self.assertEqual(probe(current, JSON_FAIL="1"), "RELAY_LEGACY")
        self.assertEqual(probe(current, RESIZE_FAIL="1"), "RELAY_SHARED")
        self.assertEqual(probe(current, MODES_FAIL="1"), "RELAY_READY")
        self.assertEqual(probe(current, STATUS_FAIL="1"), "RELAY_INSTALL")
        for old, state in (
            ("2d63d669f4e15b3970cdd0a956aa9cf60aae14a780310170d0292da2f3453d7f", "RELAY_READY"),
            ("a03006f6d61c05c66ef2ead13549c8333fe301df23e9d374f994eb9e392eeab5", "RELAY_READY"),
            ("772f687bd1ac830ea56ee5fbaddef3adb4eb9b828f90a0b294733efbc334eac3", "RELAY_READY"),
            ("a4287c80aefb4ad7518352363644f3135e1d900542762bc0d75d771a320f5e32", "RELAY_READY"),
            ("de4e8b92cb38ed313c4f08cdbf4fc9f81bf5b72144ef4a6941de74636d848ad0", "RELAY_READY"),
            ("a02d0fe9d680a142fc38fb7920231b84682e190686ee3f914f49a18f82ff524b", "RELAY_READY"),
            ("e0b225a97d32ebd27ece5a8d949f112106e8338a8a78d35c6db9b6218a2c6cc0", "RELAY_READY"),
            ("8d08131f4400be0f30841d0c837681b9c8e163301faf3dc0c3c482fd01513710", "RELAY_READY"),
            ("3fddf8544caa282ca0c8ccfa2934335965ed76a67f4b828208b3c38353e293a1", "RELAY_READY"),
            ("96847f6578437e8869f5f70111d4a598ce0ee8888fe4c82f13ecad0142f81435", "RELAY_READY"),
            ("9b71a88fd0465fd6619938ba697d91b02c6d29445197a28e15332e7141a0378b", "RELAY_SHARED"),
            ("709e1e903ce384bd788b71a94141840c9ea717700d07885ca539f49e5ca0dcda", "RELAY_SHARED"),
            ("9f021ddce0afe51c24350e16e4ffef4aa32f58d495b057e9aeacd5ffcce5c93b", "RELAY_LEGACY"),
            ("dcce417936acdad0e84548d82084771f462e48e83209da5f0f1bd190f30c74be", "RELAY_LEGACY"),
            ("9692e739dfb4760495fbc508afa341a75ed5ddf1f8ae6bfa2ee07b9b01165b6d", "RELAY_DIRECT"),
            ("bf584340d11ad2a9513fbe83678b749c95ad3753fe0801294b02d96872cf5fd2", "RELAY_DIRECT"),
            ("c4d2c2af5c9836498d1057bfac51952ef3bfdfc3e18832705d67dead5aeeb805", "RELAY_LEGACY"),
            ("91fd65f75d42a31beef5f9e732d917441f81ff149e57e5dabf9ee5197f7d27d1", "RELAY_LEGACY"),
        ):
            legacy = template.replace(old, digest)
            self.assertEqual(probe(legacy), state)
            self.assertEqual(probe(legacy, STATUS_FAIL="1"), "RELAY_INSTALL")
        self.bin.write_bytes(b"#!/bin/sh\n: > \"$HOME/ran\"\n")
        self.assertEqual(probe(current), "RELAY_INSTALL")
        self.assertFalse((self.home / "ran").exists())
        self.assertFalse(self.calls.exists())

    def test_install_and_repeat(self):
        self.install()
        self.assertEqual(self.bin.read_bytes(), self.binary)
        self.assertEqual(self.bin.stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.unit.read_bytes(), b"# pico-server-sha256=" +
                         hashlib.sha256(self.binary).hexdigest().encode() + b"\n" + UNIT)
        self.assertIn("ExecStart=%h/.local/bin/pico-server serve", self.unit.read_text())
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

    @unittest.skipUnless(Path("/proc/self/exe").exists(), "Linux procfs needed")
    def test_compatible_patch_keeps_live_sessions_until_idle(self):
        self.check_pending_upgrade("old_process")

    def test_modes_capable_update_never_restarts(self):
        self.install()
        upgraded = self.binary + b"test second version" * 25000
        with self.bin.open("rb") as old:
            self.install(program=upgraded)
            self.assertEqual(old.read(), self.binary)
        self.assertEqual(self.bin.read_bytes(), upgraded)
        calls = self.calls.read_text().splitlines()
        self.assertEqual(calls.count("enable --now " + NAME), 1)
        self.assertFalse(any(c.startswith(("start ", "restart ", "stop ")) for c in calls))

    def test_live_legacy_update_then_retry_while_idle(self):
        self.install()
        (self.home / "legacy").touch()
        upgrade = self.binary + b"color-capable"
        for state in ("attached", "detached"):
            listing = f"ID\tPID\tSTATE\tROWS\tCOLS\naa00ff11\t100\t{state}\t32\t60\n"
            self.install(program=upgrade, pending=True, LISTING=listing)
            self.assertEqual(self.bin.read_bytes(), upgrade)
            self.assertNotIn("restart ", self.calls.read_text())
        inode = self.bin.stat().st_ino
        self.install(program=upgrade)
        self.install(program=upgrade)
        self.assertEqual(self.bin.stat().st_ino, inode)
        self.assertEqual(self.calls.read_text().splitlines().count("restart " + NAME), 1)

    def test_idle_legacy_update_applies_immediately(self):
        self.install()
        (self.home / "legacy").touch()
        self.install(program=self.binary + b"color-capable")
        self.assertEqual(self.calls.read_text().splitlines().count("restart " + NAME), 1)
        self.assertFalse((self.home / "legacy").exists())

    def test_color_daemon_waits_for_detached_sessions_before_sharing_upgrade(self):
        self.install()
        (self.home / "v121").touch()
        self.install(program=self.binary+b"1.3", pending=True,
                     LISTING="ID\tPID\tSTATE\tROWS\tCOLS\naaaa1111\t54\tdetached\t12\t31\n")
        self.assertNotIn("restart ",self.calls.read_text())
        self.install(program=self.binary+b"1.3")
        self.assertEqual(self.calls.read_text().splitlines().count("restart "+NAME),1)
        self.assertFalse((self.home / "v121").exists())

    def test_shared_daemon_pending_until_idle_then_upgrade(self):
        self.install()
        (self.home / "v130").touch()
        upgrade = self.binary+b"1.3.1"
        for state in ("attached", "detached"):
            self.install(program=upgrade, pending=True,
                         LISTING=f"ID\tPID\tSTATE\tROWS\tCOLS\nbadc0ffe\t52\t{state}\t30\t80\n")
        self.assertNotIn("restart ", self.calls.read_text())
        self.install(program=upgrade)
        self.install(program=upgrade)
        self.assertEqual(self.calls.read_text().splitlines().count("restart "+NAME),1)
        self.assertFalse((self.home / "v130").exists())

    def test_shared_daemon_restart_must_enable_resize(self):
        self.install()
        (self.home / "v130").touch()
        self.install(success=False, RESTART_STALE="1")
        self.assertTrue((self.home / "v130").exists())
        self.install()
        self.assertFalse((self.home / "v130").exists())

    def test_viewport_daemon_preserves_tabs_until_idle_before_restoring_modes(self):
        self.install()
        (self.home / "v131").touch()
        upgrade = self.binary+b"1.3.2"
        for state in ("attached", "detached"):
            self.install(program=upgrade, pending=True,
                         LISTING=f"ID\tPID\tSTATE\tROWS\tCOLS\nbadc0ffe\t52\t{state}\t30\t80\n")
        self.assertNotIn("restart ", self.calls.read_text())
        self.install(program=upgrade, success=False, RESTART_STALE="1")
        self.install(program=upgrade)
        self.install(program=upgrade)
        self.assertEqual(self.calls.read_text().splitlines().count("restart "+NAME),2)
        self.assertFalse((self.home / "v131").exists())

    def test_132_daemon_keeps_live_tabs_until_image_frame_upgrade_is_safe(self):
        self.check_pending_upgrade("v132")

    def test_133_daemon_keeps_live_tabs_until_utf8_upgrade_is_safe(self):
        self.check_pending_upgrade("v133")

    def check_pending_upgrade(self, version):
        self.install()
        (self.home / version).touch()
        upgraded = self.binary + b"1.3.5"
        for state in ("attached", "detached"):
            self.install(program=upgraded, pending=True,
                         LISTING=f"ID\tPID\tSTATE\tROWS\tCOLS\nbadc0ffe\t52\t{state}\t30\t80\n")
        self.assertNotIn("restart ", self.calls.read_text())
        self.install(program=upgraded)
        self.install(program=upgraded)
        self.assertFalse((self.home / version).exists())
        self.assertEqual(self.calls.read_text().splitlines().count("restart "+NAME),1)

    def test_no_restart_without_positive_idle_check(self):
        self.install()
        (self.home / "legacy").touch()
        for env in (dict(STATUS_FAIL="1"), dict(LIST_FAIL="1"), dict(LISTING=""),
                    dict(LISTING="unknown\n"), dict(LISTING="ID\tPID\tSTATE\tROWS\tCOLS"),
                    dict(LISTING="ID\tPID\tSTATE\tROWS\tCOLS\n\n")):
            with self.subTest(env=env):
                self.install(pending=True, **env)
        (self.home / "tools/flock").unlink(missing_ok=True)
        self.install(pending=True)
        self.assertNotIn("restart ", self.calls.read_text())

    def test_failed_or_stale_restart_is_not_ready(self):
        self.install()
        (self.home / "legacy").touch()
        self.install(success=False, RESTART_FAIL="1")
        self.install(success=False, RESTART_STALE="1")
        self.install()
        self.assertFalse((self.home / "legacy").exists())

    def test_first_start_must_confirm_sharing(self):
        self.install(success=False, JSON_FAIL="1")
        self.assertNotIn("restart ", self.calls.read_text())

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
        self.install(FRAGMENT="/other/pico-server.service", success=False)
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
