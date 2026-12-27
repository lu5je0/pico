import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import publish


class PublishTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "android").mkdir()
        (self.root / "releases/android/notes").mkdir(parents=True)
        self.base = "https://transfer.example:21443/d/test_ID/"
        (self.root / "releases/android/update-url.txt").write_text(self.base)
        (self.root / "android/build.gradle.kts").write_text('buildToolsVersion = "36.0.0"')
        self.dist = self.root / "dist"
        self.dist.mkdir()
        self.data = b"signed APK fixture"
        self.release = dict(package_name="dev.relay.ssh", version_code=3, version_name="0.1.2",
                            filename="RelaySSH-0.1.2.apk", size=len(self.data),
                            sha256=hashlib.sha256(self.data).hexdigest(), notes="检查更新")
        self.raw = json.dumps(self.release).encode()
        (self.dist / "latest.json").write_bytes(self.raw)
        (self.dist / self.release["filename"]).write_bytes(self.data)
        (self.dist / "other.apk").touch()
        self.enterContext(patch.dict(os.environ, ANDROID_HOME="/sdk"))
        self.enterContext(patch("publish.make_release", return_value=self.release))
        self.run = self.enterContext(patch("publish.subprocess.run"))
        self.fetch = self.enterContext(patch("publish.fetch"))

    def test_only_two_files_and_remote_readback(self):
        def run(command, **kwargs):
            if command[0] != "transfer":
                self.assertEqual(command[:2], [Path("/sdk/build-tools/36.0.0/apksigner"), "verify"])
                self.assertTrue(kwargs["check"])
                return
            self.assertEqual(command[-3:-1], ["--update", "test_ID"])
            self.assertTrue(os.isatty(kwargs["stdin"]))
            directory = Path(command[-1])
            self.assertEqual({p.name for p in directory.iterdir()}, {"latest.json", self.release["filename"]})
            self.assertEqual(json.loads((directory / "latest.json").read_bytes()), self.release)
            self.assertEqual((directory / self.release["filename"]).read_bytes(), self.data)
            return subprocess.CompletedProcess(command, 0, stdout=b"Index link:    https://transfer.example:21443/v/test_ID/\n")
        self.run.side_effect = run
        self.fetch.side_effect = [json.dumps(dict(self.release, version_code=2)), self.raw, self.data]
        with patch("builtins.print"):
            publish.publish(self.root)
        self.assertEqual(self.run.call_count, 2)
        self.assertEqual([c.args[0] for c in self.fetch.call_args_list],
                         [self.base + name for name in ["latest.json", "latest.json", self.release["filename"]]])

    def test_invalid_url(self):
        for base in ("http://example/d/id/", "https://user@example/d/id/", self.base + "?x", self.base + "../"):
            with self.subTest(base=base), self.assertRaises(ValueError):
                publish.bundle_id(base)

    def test_bad_local_manifest_or_apk_or_signature_stops_before_network(self):
        manifest = self.dist / "latest.json"
        manifest.write_bytes(b"{}")
        with self.assertRaises(ValueError):
            publish.publish(self.root)
        manifest.write_bytes(self.raw)
        apk = self.dist / self.release["filename"]
        apk.write_bytes(b"!" * len(self.data))
        with self.assertRaises(ValueError):
            publish.publish(self.root)
        apk.write_bytes(self.data)
        self.run.side_effect = subprocess.CalledProcessError(1, "apksigner")
        with self.assertRaises(subprocess.CalledProcessError):
            publish.publish(self.root)
        self.fetch.assert_not_called()

    def test_remote_rollback_and_replacement_are_rejected(self):
        publish.check_version(self.release, self.release)
        for changes in ({"version_code": 4}, {"sha256": "b" * 64}, {"size": 1},
                        {"package_name": "other"}, {"version_code": False}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                publish.check_version(self.release, dict(self.release, **changes))

    def test_wrong_bundle_link_and_readback_fail(self):
        self.run.return_value = subprocess.CompletedProcess([], 0, stdout=b"Index link: https://transfer.example/v/other/")
        with self.assertRaises(ValueError):
            publish.upload(self.base, self.dist)
        with patch("publish.upload"):
            for responses in ([self.raw, b"{}"], [self.raw, self.raw, b"corrupt"]):
                self.fetch.side_effect = responses
                with self.assertRaises(ValueError):
                    publish.publish(self.root)


if __name__ == "__main__":
    unittest.main()
