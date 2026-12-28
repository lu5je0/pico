"""Offline command-level tests with a disposable GitHub release store."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import publish


class FakeGitHub:
    """Simulate only the gh release commands used by both publishers."""

    def __init__(self):
        self.rows = {}
        self.files = {}
        self.actions = []
        self.fail = None
        self.corrupt = None
        self.signer_error = False
        self.repo = "owner/pico"

    def run(self, command, **kwargs):
        assert kwargs["check"] and kwargs["capture_output"]
        if command[0] != "gh":
            assert command[:2] == [Path("/sdk/build-tools/36.0.0/apksigner"), "verify"]
            if self.signer_error:
                raise subprocess.CalledProcessError(1, command)
            return subprocess.CompletedProcess(command, 0)
        assert command[1] == "release" and command[3:5] == ["--repo", self.repo]
        assert kwargs["env"]["GH_HOST"] == "github.com"
        verb, args = command[2], command[5:]
        tag = args[0] if verb != "list" else None
        if self.fail == verb:
            raise subprocess.CalledProcessError(1, command)
        data = None
        if verb == "list":
            data = list(self.rows.values())
        elif verb == "view":
            data = dict(self.rows[tag], assets=[
                dict(name=name, size=len(content)) for name, content in self.files[tag].items()])
        elif verb == "create":
            assert "--draft" in args and tag not in self.rows
            self.rows[tag] = dict(tagName=tag, isDraft=True, isPrerelease=False, isLatest=False)
            self.files[tag] = {}
            self.actions.append(("create", tag))
        elif verb == "edit":
            assert "--draft=false" in args and self.rows[tag]["isDraft"]
            assert ("--latest" if tag.startswith("android-v") else "--latest=false") in args
            self.rows[tag]["isDraft"] = False
            if "--latest" in args:
                for row in self.rows.values():
                    row["isLatest"] = row["tagName"] == tag
            self.actions.append(("edit", tag))
        elif verb == "upload":
            path = Path(args[1])
            existing = path.name in self.files[tag]
            assert ("--clobber" in args) == existing
            if existing:
                assert tag == "wanxiang" and path.name == "model.json"
            self.files[tag][path.name] = path.read_bytes()
            self.actions.append(("replace" if existing else "upload", path.name))
        elif verb == "download":
            name = args[args.index("--pattern") + 1]
            content = self.files[tag][name]
            if name == self.corrupt:
                content = bytes([content[0] ^ 1]) + content[1:]
            Path(args[args.index("--output") + 1]).write_bytes(content)
            self.actions.append(("read", name))
        else:
            raise AssertionError(verb)
        return subprocess.CompletedProcess(command, 0, stdout=json.dumps(data).encode())


class PublishTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (self.root / "android").mkdir()
        (self.root / "releases/android").mkdir(parents=True)
        self.config = self.root / "releases/android/repository.txt"
        self.config.write_text("owner/pico\n")
        (self.root / "android/build.gradle.kts").write_text('buildToolsVersion = "36.0.0"')
        self.dist = self.root / "dist"
        self.dist.mkdir()
        self.data = b"signed APK fixture"
        self.release = dict(package_name="io.pico.android", version_code=3, version_name="0.1.2",
                            filename="pico-0.1.2.apk", size=len(self.data),
                            sha256=hashlib.sha256(self.data).hexdigest(), notes="检查更新")
        (self.dist / "other.apk").touch()
        self.stage()
        self.enterContext(patch.dict(os.environ, ANDROID_HOME="/sdk"))
        self.enterContext(patch("publish.make_release", return_value=self.release))
        self.enterContext(patch("builtins.print"))
        self.git = FakeGitHub()
        self.run = self.enterContext(patch("publish.subprocess.run", side_effect=self.git.run))

    def stage(self):
        (self.dist / "latest.json").write_bytes(json.dumps(self.release).encode())
        (self.dist / self.release["filename"]).write_bytes(self.data)

    def test_publish_immutable_versions_and_verify_again(self):
        publish.publish(self.root, github_release=True, create=True)
        tag = "android-v0.1.2"
        self.assertEqual(set(self.git.files[tag]), {"latest.json", self.release["filename"]})
        self.assertEqual(self.git.files[tag][self.release["filename"]], self.data)
        self.assertTrue(self.git.rows[tag]["isLatest"])
        self.assertEqual(self.git.actions[1:6], [
            ("upload", self.release["filename"]), ("read", self.release["filename"]),
            ("upload", "latest.json"), ("read", "latest.json"), ("edit", tag)])
        self.git.actions.clear()
        publish.publish(self.root, github_release=True)
        self.assertTrue(all(action == "read" for action, name in self.git.actions))
        self.release.update(version_code=4, version_name="0.1.3", filename="pico-0.1.3.apk")
        self.stage()
        publish.publish(self.root, github_release=True)
        self.assertFalse(self.git.rows[tag]["isLatest"])
        self.assertTrue(self.git.rows["android-v0.1.3"]["isLatest"])
        self.assertEqual(len(self.git.files), 2)

    def test_reject_wrong_repository(self):
        for repo in ("", "a", "../pico", "a/b/c", "github.com/a/b", "A/b\nx/y", "A/b.git",
                     "https://example.test/team/pico", "--help/pico", "user/pico?query"):
            self.config.write_text(repo)
            with self.subTest(repo=repo), self.assertRaises(ValueError):
                publish.publish(self.root, github_release=True, create=True)
        self.run.assert_not_called()

    def test_bad_local_manifest_apk_or_signature_stops_before_network(self):
        (self.dist / "latest.json").write_bytes(b"{}")
        with self.assertRaises(ValueError):
            publish.publish(self.root, github_release=True, create=True)
        self.stage()
        (self.dist / self.release["filename"]).write_bytes(b"!" * len(self.data))
        with self.assertRaises(ValueError):
            publish.publish(self.root, github_release=True, create=True)
        self.stage()
        self.git.signer_error = True
        with self.assertRaises(subprocess.CalledProcessError):
            publish.publish(self.root, github_release=True, create=True)
        self.assertEqual(self.run.call_count, 1)

    def test_no_implicit_creation_on_cli_error_or_missing_manifest(self):
        with self.assertRaises(ValueError):
            publish.publish(self.root, github_release=True)
        self.git.fail = "list"
        with self.assertRaises(subprocess.CalledProcessError):
            publish.publish(self.root, github_release=True, create=True)
        self.assertFalse(self.git.actions)
        self.git.fail = None
        publish.publish(self.root, github_release=True, create=True)
        self.git.actions.clear()
        self.git.files["android-v0.1.2"].pop("latest.json")
        for create in (False, True):
            with self.assertRaises(ValueError):
                publish.publish(self.root, github_release=True, create=create)
        self.assertFalse(self.git.actions)

    def test_remote_rollback_and_replacement_are_rejected(self):
        for changes in ({"version_code": 4}, {"sha256": "b" * 64}, {"size": 1},
                        {"package_name": "other"}, {"version_code": False}, {"size": publish.MAX_APK + 1}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                publish.check_version(self.release, dict(self.release, **changes))

    def test_failed_readback_leaves_retryable_draft(self):
        self.git.corrupt = self.release["filename"]
        with self.assertRaises(ValueError):
            publish.publish(self.root, github_release=True, create=True)
        self.assertTrue(self.git.rows["android-v0.1.2"]["isDraft"])
        self.assertNotIn("latest.json", self.git.files["android-v0.1.2"])
        self.git.corrupt = None
        publish.publish(self.root, github_release=True, create=True)
        self.assertEqual(self.git.actions.count(("upload", self.release["filename"])), 1)


if __name__ == "__main__":
    unittest.main()
