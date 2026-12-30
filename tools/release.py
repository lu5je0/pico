#!/usr/bin/env python3
"""校验本地 pico 安装包，生成与 APK 同目录的静态更新清单。"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "io.pico.android"
GRADLE = Path("android/build.gradle.kts")
ANDROID_REPOSITORY = GRADLE.with_name("repository.txt")


def make_release(root=ROOT, aapt=None, *, notes=""):
    gradle = (root / GRADLE).read_text(encoding="utf-8")

    def setting(key, value_pattern):
        match = re.search(rf"^\s*{key}\s*=\s*{value_pattern}\s*$", gradle, re.MULTILINE)
        if not match:
            raise ValueError(f"build.gradle.kts 中的 {key} 缺失或格式无效")
        return match[1]

    version = setting("versionName", r'"([A-Za-z0-9][A-Za-z0-9._-]*)"')
    code = int(setting("versionCode", r"([1-9][0-9]*)"))
    if aapt is None:
        sdk = os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT")
        if not sdk:
            raise ValueError("请指定 --aapt 或设置 ANDROID_HOME")
        tools = setting("buildToolsVersion", r'"([A-Za-z0-9._-]+)"')
        aapt = Path(sdk) / "build-tools" / tools / "aapt"

    apk = root / "dist" / f"pico-{version}.apk"
    if not isinstance(notes, str) or len(notes) > 10000:
        raise ValueError("更新说明必须是 10000 字以内的文本")
    notes = notes.strip()
    badging = subprocess.check_output([aapt, "dump", "badging", apk], text=True)
    info = re.search(r"^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'", badging, re.MULTILINE)
    if not info or (info[1], int(info[2]), info[3]) != (PACKAGE, code, version):
        raise ValueError("APK 的包名或版本与项目不一致，请重新构建")
    with apk.open("rb") as stream:
        size = os.fstat(stream.fileno()).st_size
        sha256 = hashlib.file_digest(stream, "sha256").hexdigest()
    return dict(package_name=PACKAGE, version_code=code, version_name=version,
                filename=apk.name, size=size, sha256=sha256, notes=notes)


def write_manifest(path, release):
    # 清单与临时文件位于同一文件系统，检查更新时只会读到完整版本。
    tmp = tempfile.NamedTemporaryFile(mode="w", dir=path.parent, encoding="utf-8", delete=False)
    try:
        with tmp:
            json.dump(release, tmp, ensure_ascii=False, indent=2)
            tmp.write("\n")
            tmp.flush()
            os.fsync(tmp.fileno())
        os.replace(tmp.name, path)
    finally:
        Path(tmp.name).unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--aapt", type=Path, help="Android SDK Build Tools 的 aapt 路径")
    args = parser.parse_args()
    try:
        release = make_release(aapt=args.aapt, notes=os.getenv("PICO_RELEASE_NOTES", ""))
        write_manifest(ROOT / "dist" / "latest.json", release)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"生成更新清单失败，{error}") from error
    print(f"已生成 dist/latest.json  ·  {release['filename']}")


if __name__ == "__main__":
    main()
