"""Offline tests. No transfer process, account, network or project signing files."""
import base64
import hashlib
import io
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


class ModelTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (self.root / "android").mkdir()
        (self.root / "releases/android/notes").mkdir(parents=True)
        self.app = "https://transfer.example:8443/d/app_id/"
        self.base = "https://transfer.example:8443/d/model_id/"
        (self.root / "releases/android/update-url.txt").write_text(self.app)
        self.config = self.root / "releases/android/model-url.txt"
        self.source = self.root / "source.gram"
        self.notice = self.root / "notice.md"
        self.notice.write_text("模型授权说明\n", encoding="utf-8")
        self.raw = struct.pack("<32sIII", b"Rime::Grammar/1.0", 0, 2, 4) + b"abcdefgh"
        self.source.write_bytes(self.raw)
        self.files = {}
        self.index = self.base.replace("/d/", "/v/")
        self.run = self.enterContext(patch.object(model.subprocess, "run", side_effect=self.transfer))
        self.fetch = self.enterContext(patch.object(model, "fetch", side_effect=self.download))
        self.opener = self.enterContext(patch.object(model, "build_opener"))
        self.opener.return_value.open.side_effect = self.response
        self.enterContext(patch.object(model, "signature", side_effect=self.sign))
        self.enterContext(patch("builtins.print"))
        self.enterContext(patch.object(model, "CHUNK", 256))

    def sign(self, root, info, verify=False):
        value = base64.b64encode(hashlib.sha256(model.canonical(info)).digest()).decode()
        if verify and info["signature"] != value:
            raise model.ModelError("bad fixture signature")
        return value

    def transfer(self, cmd, **kwargs):
        self.assertEqual(cmd[:8], ["transfer", "--yes", "--entry", "none", "--expire", "never",
                                   "--bundle-name", "pico 万象模型"])
        self.assertEqual(kwargs["env"]["TRANSFER_HOST"], "https://transfer.example:8443")
        self.assertTrue(os.isatty(kwargs["stdin"]))
        self.assertEqual(cmd[8:-1], ["--update", "model_id"] if self.config.exists() else [])
        directory = Path(cmd[-1])
        self.files = {p.name: p.read_bytes() for p in directory.iterdir()}
        self.assertEqual(set(self.files), {model.MODEL, "NOTICE.txt", "model.json"})
        self.assertEqual(self.files[model.MODEL], self.raw)
        self.assertEqual(self.files["NOTICE.txt"], self.notice.read_bytes())
        return subprocess.CompletedProcess(cmd, 0, stdout=f"Index link:    {self.index}\n".encode())

    def download(self, url, *args):
        self.assertTrue(url.startswith(self.base))
        return self.files[url.removeprefix(self.base)]

    def response(self, request, **kwargs):
        self.assertEqual(request.full_url, self.base + model.MODEL)
        body = io.BytesIO(self.files[model.MODEL])
        body.status = 200
        return body

    def publish(self, code=1, version="lts-1", create=False):
        model.publish(self.source, code, version, self.notice, create, self.root)

    def test_create_then_update_same_directory(self):
        self.publish(create=True)
        self.assertEqual(self.config.read_text(), self.base + "\n")
        self.assertEqual((self.root / "releases/android/update-url.txt").read_text(), self.app)
        info = json.loads(self.files["model.json"])
        self.assertEqual(set(info), {"version_code", "version_name", "signature", "size", "sha256"})
        digest = hashlib.sha256(self.raw).hexdigest()
        self.assertEqual(model.canonical(info), f"pawssh-wanxiang-v1\n1\nlts-1\n52\n{digest}\n".encode())
        self.publish(code=2, version="lts-2")
        self.assertEqual(json.loads(self.files["model.json"])["version_code"], 2)
        self.assertEqual(self.run.call_count, 2)

    def test_refuse_existing_missing_or_wrong_destination(self):
        with self.assertRaises(ValueError):
            self.publish()
        for url in (self.app, self.app.replace("app_id", "APP_ID"), self.base + "?x",
                    "https://other/d/test/", "http://transfer.example:8443/d/bad/"):
            self.config.write_text(url)
            with self.subTest(url=url), self.assertRaises(ValueError):
                self.publish()
        with self.assertRaises(ValueError):
            self.publish(create=True)
        self.run.assert_not_called()
        self.fetch.assert_not_called()

    def test_refuse_downgrade_replacement_and_unsigned_bundle(self):
        self.publish(code=2, create=True)
        for code, version in [(1, "lts-1"), (2, "replacement")]:
            with self.assertRaises(ValueError):
                self.publish(code=code, version=version)
        previous = json.loads(self.files["model.json"])
        for info in (dict(previous, version_code=1), dict(previous, signature="wrong"), {"package_name": "demo"}):
            self.files["model.json"] = json.dumps(info).encode()
            with self.assertRaises(ValueError):
                self.publish(code=3)
        self.assertEqual(self.run.call_count, 1)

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
        self.fetch.assert_not_called()

    def test_wrong_returned_directory_does_not_create_url(self):
        for url in (self.app.replace("/d/", "/v/"), "https://other/v/model/", self.base):
            self.index = url
            with self.assertRaises(ValueError):
                self.publish(create=True)
            self.assertFalse(self.config.exists())
        self.fetch.assert_not_called()

    def test_only_save_url_after_verified_readback(self):
        for key in (model.MODEL, "model.json", "NOTICE.txt"):
            def corrupt(*args, **kwargs):
                result = self.transfer(*args, **kwargs)
                self.files[key] = b"x" + self.files[key][1:]
                return result
            self.run.side_effect = corrupt
            with self.subTest(file=key), self.assertRaises(ValueError):
                self.publish(create=True)
            self.assertFalse(self.config.exists())

    def test_streaming_readback(self):
        count = 1 << 16
        self.raw = struct.pack("<32sIII", b"Rime::Grammar/1.0", 0, count, 4) + bytes(4 * count)
        self.source.write_bytes(self.raw)
        body = io.BytesIO(self.raw)
        body.status = 200
        self.opener.return_value.open.side_effect = lambda *args, **kwargs: body
        with patch.object(body, "read", wraps=body.read) as read:
            self.publish(create=True)
            self.assertGreater(read.call_count, 2)
            self.assertTrue(all(c.args == (model.CHUNK,) for c in read.call_args_list))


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
