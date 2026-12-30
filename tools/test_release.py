import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from release import make_release, write_manifest


class ReleaseTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        (self.root / "android").mkdir()
        (self.root / "dist").mkdir()
        self.gradle = self.root / "android/build.gradle.kts"
        self.gradle.write_text('versionName = "0.1.2"\nversionCode = 3\nbuildToolsVersion = "36.0.0"\n')
        self.apk = self.root / "dist" / "pico-0.1.2.apk"
        self.apk.write_bytes(b"apk data")
        self.badging = "package: name='io.pico.android' versionCode='3' versionName='0.1.2' sdkVersion='26'\n"

    def test_manifest_matches_local_apk(self):
        with patch.dict("os.environ", ANDROID_HOME="/sdk"), \
                patch("release.subprocess.check_output", return_value=self.badging) as dump:
            release = make_release(self.root)
        dump.assert_called_once_with([Path("/sdk/build-tools/36.0.0/aapt"), "dump", "badging", self.apk], text=True)
        target = self.root / "dist" / "latest.json"
        write_manifest(target, release)
        self.assertEqual(json.loads(target.read_text(encoding="utf-8")), {
            "package_name": "io.pico.android", "version_code": 3, "version_name": "0.1.2",
            "filename": "pico-0.1.2.apk", "size": 8,
            "sha256": hashlib.sha256(b"apk data").hexdigest(), "notes": "",
        })

    def test_optional_notes_only_appear_in_manifest(self):
        with patch("release.subprocess.check_output", return_value=self.badging):
            release = make_release(self.root, "aapt", notes="新增检查更新。\n")
        self.assertEqual(release["notes"], "新增检查更新。")
        self.assertFalse((self.root / "releases").exists())

    def test_wrong_package_or_version_fails(self):
        for output in ("", self.badging.replace("io.pico.android", "io.other.android"),
                       self.badging.replace("'3'", "'4'"), self.badging.replace("0.1.2", "0.1.1")):
            with self.subTest(output=output), patch("release.subprocess.check_output", return_value=output):
                with self.assertRaises(ValueError):
                    make_release(self.root, "aapt")

    def test_invalid_version_and_invalid_notes_fail_before_dump(self):
        with patch("release.subprocess.check_output") as dump:
            for invalid in (None, 1, "x" * 10001):
                with self.assertRaises(ValueError):
                    make_release(self.root, "aapt", notes=invalid)
            self.gradle.write_text('versionName = "../file"\nversionCode = 3\n')
            with self.assertRaises(ValueError):
                make_release(self.root, "aapt")
            dump.assert_not_called()

    def test_failed_write_preserves_previous_manifest(self):
        target = self.root / "dist" / "latest.json"
        target.write_bytes(b"previous")
        with patch("release.os.replace", side_effect=OSError("test failure")):
            with self.assertRaises(OSError):
                write_manifest(target, {"version_code": 3})
        self.assertEqual(target.read_bytes(), b"previous")
        self.assertEqual(set(target.parent.iterdir()), {self.apk, target})


if __name__ == "__main__":
    unittest.main()
