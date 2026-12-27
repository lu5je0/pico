#!/usr/bin/env python3
"""将已构建的 pico APK 和静态清单发布到项目专用的 transfer 目录。"""
import fcntl
import hashlib
from http.client import HTTPException
import json
import os
from pathlib import Path
import pty
import re
import shutil
import subprocess
import tempfile
from urllib.request import HTTPRedirectHandler, Request, build_opener

from release import ANDROID_RELEASES, GRADLE, PACKAGE, ROOT, make_release, write_manifest


def bundle_id(base):
    match = re.fullmatch(r"https://[A-Za-z0-9.-]+(?::[0-9]+)?/d/([A-Za-z0-9_-]+)/", base)
    if not match:
        raise ValueError("update-url.txt 中的固定下载目录格式无效")
    return match[1]


def stage(root, directory):
    sdk = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT")
    version = re.search(r'buildToolsVersion\s*=\s*"([A-Za-z0-9._-]+)"',
                        (root / GRADLE).read_text(encoding="utf-8"))
    if not sdk or not version:
        raise ValueError("找不到 Android Build Tools，请使用项目的 Nix 开发环境")
    tools = Path(sdk) / "build-tools" / version[1]
    current = make_release(root, tools / "aapt")
    local = json.loads((root / "dist" / "latest.json").read_bytes())
    if local != current:
        raise ValueError("本地清单与当前版本或 APK 不一致，请重新构建")
    apk = directory / current["filename"]
    shutil.copyfile(root / "dist" / apk.name, apk)
    with apk.open("rb") as stream:
        if apk.stat().st_size != current["size"] or hashlib.file_digest(stream, "sha256").hexdigest() != current["sha256"]:
            raise ValueError("准备发布时 APK 已改变")
    subprocess.run([tools / "apksigner", "verify", apk], check=True, capture_output=True)
    write_manifest(directory / "latest.json", current)
    return current


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def fetch(url, limit=65536):
    request = Request(url, headers={"Cache-Control": "no-cache"})
    with build_opener(NoRedirect).open(request, timeout=45) as response:
        data = response.read(limit + 1)
        if response.status != 200 or len(data) > limit:
            raise ValueError("远端文件响应异常")
        return data


def check_version(current, live):
    if (not isinstance(live, dict) or live.get("package_name") != PACKAGE
            or type(live.get("version_code")) is not int or live["version_code"] < 1):
        raise ValueError("远端目录没有有效的 pico 版本清单")
    code = live["version_code"]
    if code > current["version_code"]:
        raise ValueError("拒绝降级已发布版本")
    if code == current["version_code"] and any(
            live.get(k) != current[k] for k in ("version_name", "filename", "size", "sha256")):
        raise ValueError("拒绝替换同一版本的安装包，请递增版本号")


def upload(base, directory):
    command = ["transfer", "--yes", "--entry", "none", "--expire", "never",
               "--bundle-name", "pico", "--update", bundle_id(base), str(directory)]
    # transfer 遇到非终端 stdin 会忽略文件参数。它的输出可能含有私密链接。
    master, slave = pty.openpty()
    try:
        result = subprocess.run(command, stdin=slave, capture_output=True, timeout=900)
    finally:
        os.close(slave)
        os.close(master)
    match = re.search(rb"^Index link:\s+(https://\S+)", result.stdout, re.MULTILINE)
    if result.returncode or not match or match[1] != base.replace("/d/", "/v/", 1).encode():
        raise ValueError("transfer 上传未成功或返回的目录不匹配，请核对发布状态")


def publish(root=ROOT):
    base = (root / ANDROID_RELEASES / "update-url.txt").read_text(encoding="utf-8").strip()
    bundle_id(base)
    with (root / "dist" / ".publish.lock").open("a") as lock, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(lock, fcntl.LOCK_EX)
        directory = Path(tmp)
        release = stage(root, directory)
        check_version(release, json.loads(fetch(base + "latest.json")))
        upload(base, directory)
        if json.loads(fetch(base + "latest.json")) != release:
            raise ValueError("发布后回读清单与本地不匹配")
        data = fetch(base + release["filename"], release["size"])
        if len(data) != release["size"] or hashlib.sha256(data).hexdigest() != release["sha256"]:
            raise ValueError("发布后回读 APK 与本地不匹配")
        print(f"已发布并校验 {release['filename']} 和 latest.json")


if __name__ == "__main__":
    try:
        publish()
    except (OSError, HTTPException, subprocess.SubprocessError, ValueError) as error:
        # 不输出 transfer 的命令行、返回内容和私密下载地址。
        reason = str(error) if isinstance(error, ValueError) else type(error).__name__
        raise SystemExit(f"发布失败，{reason}") from None
