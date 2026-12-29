"""JNI packaging checks use synthetic files and do not require an Android SDK."""
from pathlib import Path
from runpy import run_path
from tempfile import TemporaryDirectory
import unittest
from zipfile import ZipFile


artifacts = run_path(str(Path(__file__).with_name("check-artifacts.py")))
check_apk = artifacts["check_apk"]


class AndroidLibraries(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.apk = Path(temp.name) / "test.apk"
        self.source = Path(temp.name) / "library"
        self.source.write_bytes(b"new")
        self.entries = {name: self.source for name in artifacts["ANDROID_LIBS"]}
        self.core = "lib/x86_64/libpicocore.so"

    def package(self, names):
        with ZipFile(self.apk, "w") as archive:
            for name in names:
                archive.write(self.source, name)

    def test_missing_from_both_output_and_apk(self):
        del self.entries[self.core]
        self.package(self.entries)
        with self.assertRaisesRegex(ValueError, "missing .*libpicocore"):
            check_apk(self.apk, self.entries)

    def test_unexpected_library_in_apk(self):
        self.package([*self.entries, "lib/arm64-v8a/libstale.so"])
        with self.assertRaisesRegex(ValueError, "unexpected .*libstale"):
            check_apk(self.apk, self.entries)

    def test_stale_bytes_in_apk(self):
        self.package(self.entries)
        self.source.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "does not match"):
            check_apk(self.apk, self.entries)
