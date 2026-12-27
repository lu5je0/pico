"""Offline tests of the standalone model release and an ephemeral signing key."""
import base64
import hashlib
import json
import os
from pathlib import Path
import secrets
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import publish_model as model
from test_publish import FakeGitHub


class ModelTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (self.root / "releases/android").mkdir(parents=True)
        (self.root / "releases/android/repository.txt").write_text("owner/pico\n")
        self.source = self.root / "source.gram"
        self.notice = self.root / "notice.md"
        self.notice.write_text("模型授权说明\n", encoding="utf-8")
        self.raw = struct.pack("<32sIII", b"Rime::Grammar/1.0", 0, 2, 4) + b"abcdefgh"
        self.source.write_bytes(self.raw)
        self.git = FakeGitHub()
        self.app = "android-v0.1.2"
        self.git.rows[self.app] = dict(tagName=self.app, isLatest=True, isDraft=False, isPrerelease=False)
        self.run = self.enterContext(patch("publish.subprocess.run", side_effect=self.git.run))
        self.enterContext(patch.object(model, "signature", side_effect=self.sign))
        self.enterContext(patch("builtins.print"))
        self.enterContext(patch.object(model, "CHUNK", 256))

    def sign(self, root, info, verify=False):
        value = base64.b64encode(hashlib.sha256(model.canonical(info)).digest()).decode()
        if verify and info["signature"] != value:
            raise model.ModelError("bad fixture signature")
        return value

    def publish(self, code=1, version="lts-1", create=False):
        model.publish(self.source, code, version, self.notice, create, self.root)

    def test_create_then_update_only_after_readback(self):
        self.publish(create=True)
        files = self.git.files["wanxiang"]
        self.assertEqual(set(files), {"wanxiang-lts-zh-hans-1.gram", "NOTICE-1.txt", "model.json"})
        self.assertEqual(files["wanxiang-lts-zh-hans-1.gram"], self.raw)
        self.assertEqual(files["NOTICE-1.txt"], self.notice.read_bytes())
        info = json.loads(files["model.json"])
        self.assertEqual(set(info), {"version_code", "version_name", "signature", "size", "sha256"})
        digest = hashlib.sha256(self.raw).hexdigest()
        self.assertEqual(model.canonical(info), f"pawssh-wanxiang-v1\n1\nlts-1\n52\n{digest}\n".encode())
        self.git.actions.clear()
        self.publish(code=2, version="lts-2")
        self.assertEqual(json.loads(files["model.json"])["version_code"], 2)
        self.assertTrue(self.git.rows[self.app]["isLatest"])
        self.assertFalse(self.git.rows["wanxiang"]["isLatest"])
        self.assertIn("wanxiang-lts-zh-hans-1.gram", files)
        self.assertIn("NOTICE-1.txt", files)
        publish_at = self.git.actions.index(("replace", "model.json"))
        for name in ("wanxiang-lts-zh-hans-2.gram", "NOTICE-2.txt"):
            self.assertLess(self.git.actions.index(("read", name)), publish_at)
        self.git.actions.clear()
        self.publish(code=2, version="lts-2")
        self.assertTrue(all(op == "read" for op, name in self.git.actions))

    def test_do_not_treat_errors_or_missing_manifest_as_first_publish(self):
        with self.assertRaises(ValueError):
            self.publish()
        self.git.fail = "list"
        with self.assertRaises(subprocess.CalledProcessError):
            self.publish(create=True)
        self.assertFalse(self.git.actions)
        self.git.fail = None
        self.publish(create=True)
        self.git.actions.clear()
        self.git.files["wanxiang"].pop("model.json")
        for create in (False, True):
            with self.assertRaises(ValueError):
                self.publish(code=2, create=create)
        self.assertFalse(self.git.actions)

    def test_refuse_downgrade_replacement_and_unsigned_manifest(self):
        self.publish(code=2, create=True)
        self.git.actions.clear()
        for code, version in [(1, "lts-1"), (2, "replacement")]:
            with self.assertRaises(ValueError):
                self.publish(code=code, version=version)
        files = self.git.files["wanxiang"]
        previous = json.loads(files["model.json"])
        for info in (dict(previous, version_code=1), dict(previous, signature="wrong"), {"package_name": "demo"}):
            files["model.json"] = json.dumps(info).encode()
            with self.assertRaises(ValueError):
                self.publish(code=3)
        self.assertTrue(all(op == "read" for op, name in self.git.actions))

    def test_refuse_invalid_input_before_upload(self):
        for code, version in [(True, "ok"), (0, "ok"), (1, "x" * 65), (1, "bad\nline"), (1, "")]:
            with self.assertRaises(ValueError):
                self.publish(code=code, version=version, create=True)
        for src in (b"", self.raw[:-1], b"PK\x03\x04" + self.raw, self.raw[:40] + b"\0" * 12):
            self.source.write_bytes(src)
            with self.assertRaises(ValueError):
                self.publish(create=True)
        with self.source.open("wb") as fp:
            fp.truncate(model.LIMIT + 1)
        with self.assertRaises(ValueError):
            self.publish(create=True)
        self.run.assert_not_called()

    def test_integrity_and_recovery_of_partial_upload(self):
        self.publish(create=True)
        files = self.git.files["wanxiang"]
        previous = files["model.json"]
        for name in ("wanxiang-lts-zh-hans-2.gram", "NOTICE-2.txt"):
            self.git.corrupt = name
            with self.assertRaises(ValueError):
                self.publish(code=2)
            self.assertEqual(files["model.json"], previous)
        self.git.corrupt = None
        self.publish(code=2)
        self.assertEqual(json.loads(files["model.json"])["version_code"], 2)
        self.assertEqual(self.git.actions.count(("upload", "wanxiang-lts-zh-hans-2.gram")), 1)

    def test_model_readback_is_streamed(self):
        count = 1 << 16
        self.raw = struct.pack("<32sIII", b"Rime::Grammar/1.0", 0, count, 4) + bytes(4 * count)
        self.source.write_bytes(self.raw)
        original = Path.read_bytes

        def small_files_only(path):
            if path.suffix == ".gram" and path.name in self.git.files.get("wanxiang", {}):
                self.fail("model readback must use a bounded digest")
            return original(path)

        with patch.object(Path, "read_bytes", small_files_only):
            self.publish(create=True)


class JavaTest(unittest.TestCase):
    def test_round_trip_with_temporary_key(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        signing = root / ".signing"
        signing.mkdir()
        password = secrets.token_hex(24)
        tmp = root / "test-password"
        tmp.write_text(password + "\n")
        (signing / "signing.properties").write_text("password=" + password + "\n")
        keytool = Path(os.environ["JAVA_HOME"]) / "bin/keytool" if os.getenv("JAVA_HOME") else "keytool"
        subprocess.run([keytool, "-genkeypair", "-keystore", signing / "relay.jks", "-alias", "relay",
                        "-storepass:file", tmp, "-keypass:file", tmp, "-keyalg", "RSA", "-keysize", "2048",
                        "-validity", "1", "-dname", "CN=Test"], capture_output=True, check=True, timeout=60)
        info = dict(version_code=1, version_name="test", sha256="a" * 64, size=52)
        info["signature"] = model.signature(root, info)
        self.assertEqual(len(base64.b64decode(info["signature"], validate=True)), 256)
        model.signature(root, info, verify=True)
        with self.assertRaises(ValueError):
            model.signature(root, dict(info, size=53), verify=True)


if __name__ == "__main__":
    unittest.main()
