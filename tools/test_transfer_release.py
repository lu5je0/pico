"""Offline mirror tests. All hosts, credentials, artifacts and CLIs are fixtures."""
from base64 import b64encode
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import stat
import subprocess
import unittest
from unittest.mock import patch

import publish
import publish_model
import test_publish
import transfer_release as transfer


def encoded(data):
    return (json.dumps(data, ensure_ascii=False, indent=2) + "\n").encode()


class TransferTest(unittest.TestCase):
    def setUp(self):
        fixture = self.fixture = test_publish.PublishTest()
        self.addCleanup(fixture.doCleanups)
        fixture.setUp()
        self.state = fixture.root / "state"
        self.enterContext(patch.dict(os.environ, XDG_STATE_HOME=str(self.state)))
        self.cfg = self.state / "pico/publish/transfer-url.txt"
        self.model = self.cfg.parent / "model"
        self.model.mkdir(parents=True)
        self.host = "https://mirror.example:9443"
        self.bundle = "fake-bundle"
        self.url = f"{self.host}/d/{self.bundle}/"
        self.cfg.write_text(self.url + "\n")
        self.cfg.chmod(0o600)
        self.gram = "wanxiang-lts-zh-hans-1.gram"
        raw = b"test model"
        info = dict(version_code=1, version_name="lts", size=len(raw), sha256=sha256(raw).hexdigest())
        info["signature"] = b64encode(sha256(publish_model.canonical(info)).digest()).decode()
        old = dict(fixture.release, version_code=2, version_name="0.1.1", filename="pico-0.1.1.apk")
        self.files = {self.gram: raw, "NOTICE-1.txt": b"Notice", "model.json": encoded(info)}
        for name, data in self.files.items():
            (self.model / name).write_bytes(data)
        self.files.update({"pico.json": encoded(old), old["filename"]: fixture.data})
        self.previous = self.files.copy()
        self.updates = []
        self.reads = []
        self.break_upload = self.concurrent = self.failed_cli = self.bad_cert = self.bad_version = False
        self.status = 200
        fixture.run.side_effect = self.command
        self.enterContext(patch("transfer_release.http.client.HTTPSConnection", self.connection))

    def connection(self, host, timeout):
        self.assertEqual(host, "mirror.example:9443")
        return self

    def request(self, method, path, headers):
        self.assertEqual(method, "GET")
        self.assertEqual(headers, {"Cache-Control": "no-cache"})
        self.assertTrue(path.startswith(f"/d/{self.bundle}/"))
        self.requested = path.split("/")[-1]

    def getresponse(self):
        self.reads.append(self.requested)
        data = self.files[self.requested]
        response = BytesIO(data)
        response.status = self.status
        response.length = len(data)
        return response

    def close(self):
        pass

    def command(self, args, **kwargs):
        if args[0] == "transfer":
            self.assertTrue(os.isatty(kwargs["stdin"]))
            self.assertEqual(kwargs["env"]["TRANSFER_HOST"], self.host)
            self.assertTrue(kwargs["check"] and kwargs["capture_output"])
            if self.failed_cli:
                raise subprocess.CalledProcessError(1, args, stderr=self.url.encode())
            if args[1] == "--info":
                self.assertEqual(args[2:], [self.bundle])
                lines = [f"文件数:   {len(self.files)}"]
                lines.extend(f"            下载 {self.url}{name}" for name in self.files)
                return subprocess.CompletedProcess(args, 0, stdout="\n".join(lines).encode())
            self.assertEqual(args[1:4], ["--yes", "--update", self.bundle])
            self.assertIn(len(args[4:]), (5, 7))
            self.assertFalse(self.fixture.git.actions)
            for path in args[4:]:
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
                self.assertEqual(stat.S_IMODE(path.parent.stat().st_mode), 0o700)
            self.files = {path.name: path.read_bytes() for path in args[4:]}
            self.updates.append(self.files.copy())
            self.reads.clear()
            if self.break_upload and len(self.updates) == 1:
                self.files[self.gram] = b"broken"
                if self.concurrent:
                    self.files["pico.json"] = b'{"new":true}'
            return subprocess.CompletedProcess(args, 0, stdout=b"")
        if "--print-certs" in args:
            digest = b"a" if self.bad_cert and args[-1].name.endswith("0.1.1.apk") else b"b"
            return subprocess.CompletedProcess(args, 0, stdout=b"Signer #1 certificate SHA-256 digest: " + digest * 64)
        if args[1:3] == ["dump", "badging"]:
            previous = json.loads(self.files["pico.json"])
            code = 5 if self.bad_version else previous["version_code"]
            text = f"package: name='io.pico.android' versionCode='{code}' versionName='{previous['version_name']}'"
            return subprocess.CompletedProcess(args, 0, stdout=text)
        if any(str(a).endswith("SignModel.java") for a in args):
            ok = args[-1] == b64encode(sha256(kwargs["input"]).digest()).decode()
            return subprocess.CompletedProcess(args, 0 if ok else 1)
        if args[0] == "gh":
            self.fail("transfer must never run gh")
        return self.fixture.git.run(args, **kwargs)

    def publish(self):
        publish.publish(self.fixture.root)

    def rejected(self):
        with self.assertRaises(transfer.MirrorError) as failure:
            self.publish()
        self.assertNotIn(self.host, str(failure.exception))
        self.assertNotIn(self.bundle, str(failure.exception))
        self.assertFalse(self.fixture.git.actions)

    def test_default_is_transfer_only_exact_and_idempotent(self):
        self.publish()
        self.assertEqual(len(self.updates), 1)
        self.assertEqual(set(self.files), {"pico.json", "pico-0.1.2.apk",
                                           "model.json", self.gram, "NOTICE-1.txt"})
        for name in (self.gram, "model.json", "NOTICE-1.txt"):
            self.assertEqual(self.files[name], self.previous[name])
        self.assertFalse(self.fixture.git.actions)
        self.assertEqual(set(self.reads), set(self.files))
        self.reads.clear()
        self.publish()
        self.assertEqual(len(self.updates), 1)

    def legacy(self):
        export = dict(self.fixture.release, version_code=1, version_name="0.1.0", filename="pico-0.1.0.apk")
        self.files.update({"latest.json": encoded(export), export["filename"]: self.fixture.data})
        self.enterContext(patch.object(transfer, "EXPORT_MANIFEST_SHA256", sha256(encoded(export)).hexdigest()))

    def test_retires_only_pinned_export_even_if_current_apk_unchanged(self):
        self.publish()
        current = self.files.copy()
        self.legacy()
        self.publish()
        self.assertEqual(self.files, current)
        self.assertEqual(len(self.updates), 2)

    def test_legacy_snapshot_includes_both_apks_until_verified(self):
        self.legacy()
        old = self.files.copy()
        self.break_upload = True
        self.rejected()
        self.assertEqual(self.files, old)
        self.assertEqual(len(self.updates), 2)

    def test_reject_changed_pico_manifest_and_unknown_files_after_migration(self):
        self.publish()
        current = self.files.copy()
        for changes in ({"extra": b"x"}, {"pico.json": encoded(dict(self.fixture.release, version_code=5))},
                        {"pico-0.1.1.apk": b"changed"}):
            self.files = dict(current, **changes)
            self.rejected()
        self.assertEqual(len(self.updates), 1)

    def test_missing_setting_never_falls_back_to_github(self):
        self.cfg.unlink()
        self.rejected()
        self.assertFalse(self.reads or self.updates or self.fixture.git.files)

    def test_create_requires_explicit_github_target(self):
        with self.assertRaisesRegex(ValueError, "--github"):
            publish.publish(self.fixture.root, create=True)
        self.assertFalse(self.reads or self.updates or self.fixture.git.actions)

    def test_configuration_must_be_private_and_canonical(self):
        self.cfg.chmod(0o644)
        self.rejected()
        self.cfg.chmod(0o600)
        for bad in ("", self.url + "?x", self.url + "more", "http://example/d/id/",
                    "https://user@mirror.example/d/id/", "https://mirror.example/d/../",
                    "https://mirror.example:65536/d/id/", self.url + "\n" + self.url):
            self.cfg.write_text(bad)
            self.rejected()
        self.assertFalse(self.reads or self.updates)

    def test_reject_unknown_files_downgrades_corruption_unsigned_or_wrong_signer(self):
        for changes in ({"extra": b"unexpected"}, {self.gram: b"changed"}, {"model.json": b"{}"},
                        {"NOTICE-1.txt": b"other"}, {"pico-0.1.1.apk": b"bad"},
                        {"pico.json": encoded(dict(self.fixture.release, version_code=4))}):
            self.files = dict(self.previous, **changes)
            self.rejected()
        self.files = self.previous.copy()
        self.bad_cert = True
        self.rejected()
        self.bad_cert = False
        self.bad_version = True
        self.rejected()
        self.bad_version = False
        self.status = 302
        self.rejected()
        self.status = 200
        self.failed_cli = True
        self.rejected()
        self.failed_cli = False
        for name in ("model.json", self.gram, "NOTICE-1.txt"):
            file = self.model / name
            old = file.read_bytes()
            file.write_bytes(encoded(dict(json.loads(old), signature="AAAA")) if name == "model.json"
                             else self.url.encode())
            self.rejected()
            file.write_bytes(old)
        self.assertFalse(self.updates)

    def test_rollback_after_corrupt_readback_preserves_old_model_and_apk(self):
        self.break_upload = True
        self.rejected()
        self.assertEqual(len(self.updates), 2)
        self.assertEqual(self.files, self.previous)

    def test_no_rollback_over_another_publishers_manifest(self):
        self.concurrent = self.break_upload = True
        self.rejected()
        self.assertEqual(len(self.updates), 1)
        self.assertEqual(self.files["pico.json"], b'{"new":true}')

    def test_apk_update_cannot_replace_model_manifest(self):
        self.files["model.json"] += b"\n"
        self.rejected()
        self.assertFalse(self.updates)


if __name__ == "__main__":
    unittest.main()
