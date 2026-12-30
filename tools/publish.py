#!/usr/bin/env python3
"""默认只发布签名 APK 和清单到 transfer。显式指定 --github 时仅发布到 GitHub Releases。"""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

from release import ANDROID_REPOSITORY, GRADLE, PACKAGE, ROOT, make_release, write_manifest

MAX_MANIFEST = 64 * 1024
MAX_APK = 128 * 1024 * 1024
PREFIX = "android-v"


def build_tools(root):
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    version = re.search(r'buildToolsVersion\s*=\s*"([A-Za-z0-9._-]+)"',
                        (root / GRADLE).read_text(encoding="utf-8"))
    if not sdk or not version:
        raise ValueError("找不到 Android Build Tools，请使用项目的 Nix 开发环境")
    return Path(sdk) / "build-tools" / version[1]


def stage(root, directory):
    tools = build_tools(root)
    local = json.loads((root / "dist" / "latest.json").read_bytes())
    if not isinstance(local, dict):
        raise ValueError("无效的本地更新清单")
    current = make_release(root, tools / "aapt", notes=local.get("notes", ""))
    check_version(current, current)
    if local != current:
        raise ValueError("本地清单与当前版本或 APK 不一致，请重新构建")
    apk = directory / current["filename"]
    shutil.copyfile(root / "dist" / apk.name, apk)
    apk.chmod(0o600)
    with apk.open("rb") as stream:
        if apk.stat().st_size != current["size"] or hashlib.file_digest(stream, "sha256").hexdigest() != current["sha256"]:
            raise ValueError("准备发布时 APK 已改变")
    subprocess.run([tools / "apksigner", "verify", apk], check=True, capture_output=True)
    write_manifest(directory / "latest.json", current)
    return current


def check_version(current, live):
    if (not isinstance(live, dict) or live.get("package_name") != PACKAGE
            or type(live.get("version_code")) is not int or not 1 <= live["version_code"] <= 2147483647
            or type(live.get("size")) is not int or not 1 <= live["size"] <= MAX_APK
            or not isinstance(live.get("version_name"), str)
            or not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,79}", live["version_name"])
            or live.get("filename") != f"pico-{live['version_name']}.apk"
            or not isinstance(live.get("sha256"), str)
            or not re.fullmatch(r"[a-f0-9]{64}", live["sha256"])):
        raise ValueError("无效的 Android 版本清单")
    if live["version_code"] > current["version_code"]:
        raise ValueError("拒绝降级已发布版本")
    if live["version_code"] == current["version_code"] and live != current:
        raise ValueError("拒绝替换同一版本的安装包或清单，请递增版本号")


def check_initial(exists, create):
    if exists and create:
        raise ValueError("已存在正式发布，后续发布请去掉 --create")
    if not exists and not create:
        raise ValueError("尚无正式发布，首次发布请用 --create")


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


class GitHub:
    """All commands target one validated repository. Never infer absence from a CLI error."""

    def __init__(self, root):
        lines = (root / ANDROID_REPOSITORY).read_text(encoding="utf-8").splitlines()
        if (len(lines) != 1 or not re.fullmatch(
                r"[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,37}[a-zA-Z0-9])?/[a-zA-Z0-9_][a-zA-Z0-9_.-]{0,99}", lines[0])
                or lines[0].endswith((".git", "."))):
            raise ValueError("repository.txt 需要单行 GitHub owner/repo")
        self.repo = lines[0]

    def run(self, command, *args):
        result = subprocess.run(
            ["gh", "release", command, "--repo", self.repo, *map(str, args)],
            env=dict(os.environ, GH_HOST="github.com", GH_PROMPT_DISABLED="1"),
            stdin=subprocess.DEVNULL, capture_output=True, timeout=900, check=True)
        return result.stdout

    def listing(self):
        # An explicit, successful listing distinguishes a first publish from
        # missing authorization or a transient 404 on an asset endpoint.
        rows = json.loads(self.run("list", "--limit", "1000", "--json",
                                   "tagName,isDraft,isPrerelease,isLatest"))
        if not isinstance(rows, list) or len(rows) >= 1000:
            raise ValueError("无法完整读取 GitHub 发布列表")
        releases = {}
        for row in rows:
            if (not isinstance(row, dict) or not isinstance(row.get("tagName"), str)
                    or row["tagName"] in releases or not row["tagName"]
                    or any(type(row.get(k)) is not bool for k in ("isDraft", "isPrerelease", "isLatest"))):
                raise ValueError("GitHub 发布列表无效")
            releases[row["tagName"]] = row
        return releases

    def assets(self, tag):
        release = json.loads(self.run("view", tag, "--json", "tagName,assets"))
        if not isinstance(release, dict) or release.get("tagName") != tag or not isinstance(release.get("assets"), list):
            raise ValueError("无法确认 GitHub 发布标签")
        sizes = {}
        for item in release["assets"]:
            if (not isinstance(item, dict) or not isinstance(item.get("name"), str)
                    or type(item.get("size")) is not int or item["size"] < 0 or item["name"] in sizes):
                raise ValueError("GitHub 附件列表无效")
            sizes[item["name"]] = item["size"]
        return sizes

    def download(self, tag, name, path, limit):
        size = self.assets(tag).get(name)
        if size is None or not 0 < size <= limit:
            raise ValueError(f"{name} 不存在或大小超出限制")
        # Keep the model off the Python heap. The generated paths and asset
        # names are local constants, not strings supplied by a remote manifest.
        self.run("download", tag, "--pattern", name, "--output", path)
        if path.stat().st_size != size:
            raise ValueError(f"{name} 回读大小不符")

    def manifest(self, tag, name):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / name
            self.download(tag, name, path, MAX_MANIFEST)
            return json.loads(path.read_bytes())

    def verify(self, tag, path):
        with tempfile.TemporaryDirectory() as tmp:
            copy = Path(tmp) / path.name
            self.download(tag, path.name, copy, path.stat().st_size)
            if copy.stat().st_size != path.stat().st_size or sha256(copy) != sha256(path):
                raise ValueError(f"{path.name} 回读摘要不符")

    def put(self, tag, path, *, replace=False):
        # Never overwrite a versioned asset, including one from a partial run.
        if replace:
            if path.name != "model.json":
                raise ValueError("只允许替换模型清单")
            self.run("upload", tag, path, "--clobber")
        elif path.name not in self.assets(tag):
            self.run("upload", tag, path)
        self.verify(tag, path)

    def draft(self, tag, title, notes):
        self.run("create", tag, "--draft", "--title", title, "--notes", notes)

    def promote(self, tag, latest):
        self.run("edit", tag, "--draft=false", "--latest" if latest else "--latest=false")
        row = self.listing().get(tag)
        if not row or row["isDraft"] or row["isPrerelease"] or row["isLatest"] != latest:
            raise ValueError("GitHub 发布状态与预期不符，请检查 Release")


def latest_android(github):
    rows = github.listing()
    releases = [row for tag, row in rows.items() if tag.startswith(PREFIX) and not row["isDraft"]]
    if not releases:
        return rows, None
    latest = [r for r in releases if r["isLatest"] and not r["isPrerelease"]]
    if len(latest) != 1:
        raise ValueError("已有 Android 版本但无法确定最新正式发布")
    return rows, latest[0]["tagName"]


def publish(root=ROOT, create=False, *, github_release=False):
    if create and not github_release:
        raise ValueError("--create 仅可与 --github 一起使用")
    github = GitHub(root) if github_release else None
    with (root / "dist" / ".publish.lock").open("a") as lock, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(lock, fcntl.LOCK_EX)
        directory = Path(tmp)
        release = stage(root, directory)
        tag = PREFIX + release["version_name"]
        apk = directory / release["filename"]
        manifest = directory / "latest.json"
        if manifest.stat().st_size > MAX_MANIFEST:
            raise ValueError("Android 清单超出大小限制")
        if github is None:
            from transfer_release import publish_transfer
            publish_transfer(root, directory, release)
            return
        rows, latest = latest_android(github)
        check_initial(latest is not None, create)
        if latest:
            previous = github.manifest(latest, "latest.json")
            check_version(release, previous)
            if PREFIX + previous["version_name"] != latest:
                raise ValueError("最新清单与发布标签不一致")
        if tag == latest:
            github.verify(tag, apk)
        else:
            if tag not in rows:
                github.draft(tag, "pico Android " + release["version_name"], release["notes"])
            elif not rows[tag]["isDraft"] or rows[tag]["isPrerelease"]:
                raise ValueError("目标发布已存在，请递增版本号")
            github.put(tag, apk)
            github.put(tag, manifest)
            if latest_android(github)[1] != latest:
                raise ValueError("上传期间最新发布已改变，请重新检查版本")
            github.promote(tag, latest=True)
        if github.manifest(tag, "latest.json") != release:
            raise ValueError("发布后回读 Android 清单与本地不一致")
        print(f"已校验 {github.repo} 的 {tag}，包含 {apk.name} 和 latest.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--github", action="store_true", help="仅发布到 GitHub Releases")
    parser.add_argument("--create", action="store_true", help="首次创建 GitHub Android 发布")
    args = parser.parse_args()
    try:
        publish(create=args.create, github_release=args.github)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        reason = str(error) if isinstance(error, ValueError) else type(error).__name__
        raise SystemExit(f"发布失败，{reason}") from None
