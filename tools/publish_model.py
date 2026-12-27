#!/usr/bin/env python3
"""发布独立的万象模型到 GitHub 的 wanxiang Release。"""
import argparse
import base64
import fcntl
import hashlib
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile

from publish import GitHub, check_initial
from release import ANDROID_RELEASES, ROOT, write_manifest

TAG = "wanxiang"
LIMIT = 512 * 1024 * 1024
CHUNK = 1024 * 1024


class ModelError(ValueError):
    pass


def canonical(info):
    code, version, size, digest = (info.get(k) for k in ("version_code", "version_name", "size", "sha256"))
    if (type(code) is not int or not 1 <= code <= 2147483647
            or not isinstance(version, str) or not re.fullmatch(r"[A-Za-z0-9._-]{1,64}", version)
            or type(size) is not int or not 0 < size <= LIMIT
            or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest)):
        raise ModelError("版本、模型大小或摘要无效")
    return f"pawssh-wanxiang-v1\n{code}\n{version}\n{size}\n{digest}\n".encode("utf-8")


def signature(root, info, verify=False):
    java = Path(os.environ["JAVA_HOME"]) / "bin/java" if os.getenv("JAVA_HOME") else "java"
    cmd = [java, Path(__file__).with_name("SignModel.java").resolve()]
    message = canonical(info)
    if verify:
        value = info.get("signature")
        if (not isinstance(value, str) or not 1 <= len(value) <= 2048 or
                base64.b64encode(base64.b64decode(value, validate=True)).decode() != value):
            raise ModelError("清单签名格式错误")
        cmd.append(value)
    result = subprocess.run(cmd, cwd=root, input=message, capture_output=True, timeout=60)
    if result.returncode:
        raise ModelError("远端模型验签失败" if verify else "签名失败，请检查 JDK 和项目签名文件")
    if not verify:
        return result.stdout.decode("ascii")


def stage(root, directory, source, code, version, notice):
    if type(code) is not int or not 1 <= code <= 2147483647:
        raise ModelError("模型版本号无效")
    for path in (source, notice):
        if not path.is_file() or path.resolve().is_relative_to((root / ".signing").resolve()):
            raise ModelError("模型或说明文件路径无效")
    if not 0 < notice.stat().st_size <= CHUNK:
        raise ModelError("说明文件为空或超过 1 MiB")
    text = notice.read_bytes()
    if not text.decode("utf-8").strip() or b"\0" in text:
        raise ModelError("需要 UTF-8 说明文件")
    (directory / f"NOTICE-{code}.txt").write_bytes(text)
    size = source.stat().st_size
    if not 44 < size <= LIMIT:
        raise ModelError("模型大小无效，最大 512 MiB")
    sha = hashlib.sha256()
    with source.open("rb") as src, (directory / f"wanxiang-lts-zh-hans-{code}.gram").open("xb") as dst:
        # Octagram 的 Metadata 后紧跟 Darts 数组，每个单元 4 字节。
        header = src.read(44)
        if len(header) != 44 or not header.startswith(b"Rime::Grammar/1.0\0"):
            raise ModelError("需要未压缩的 Rime Grammar 1.0 模型")
        count, offset = struct.unpack_from("<II", header, 36)
        if offset != 4 or 44 + count * 4 != size:
            raise ModelError("模型数据长度与文件头不符")
        src.seek(0)
        while block := src.read(CHUNK):
            if dst.tell() + len(block) > size:
                raise ModelError("准备发布时模型已改变")
            sha.update(block)
            dst.write(block)
        if dst.tell() != size:
            raise ModelError("准备发布时模型已改变")
    info = dict(version_code=code, version_name=version, size=size, sha256=sha.hexdigest())
    info["signature"] = signature(root, info)
    write_manifest(directory / "model.json", info)
    return info


def check_version(root, current, previous):
    if not isinstance(previous, dict) or previous.keys() != current.keys():
        raise ModelError("目标发布缺少有效的 pico 模型清单")
    signature(root, previous, verify=True)
    if previous["version_code"] > current["version_code"]:
        raise ModelError("拒绝降级万象模型")
    if previous["version_code"] == current["version_code"] and previous != current:
        raise ModelError("拒绝替换同一版本的模型，请递增版本号")


def publish(source, code, version, notice, create=False, root=ROOT):
    github = GitHub(root)
    with (root / ANDROID_RELEASES / "repository.txt").open(encoding="utf-8") as lock, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(lock, fcntl.LOCK_EX)
        directory = Path(tmp)
        current = stage(root, directory, source, code, version, notice)
        manifest = directory / "model.json"
        gram = directory / f"wanxiang-lts-zh-hans-{code}.gram"
        license_file = directory / f"NOTICE-{code}.txt"
        release = github.listing().get(TAG)
        if release and (release["isPrerelease"] or release["isLatest"]):
            raise ModelError("模型不能是预发布或占用 Android 最新版本")
        published = bool(release and not release["isDraft"])
        check_initial(published, create)
        previous = None
        if published:
            previous = github.manifest(TAG, "model.json")
            check_version(root, current, previous)
        elif not release:
            github.draft(TAG, "pico 万象拼音模型", "模型与授权说明按版本号发布，客户端通过 model.json 检查更新。")

        # Keep the previous manifest valid while both immutable files upload.
        # A retry can reuse either file, but only if the readback is identical.
        for path in (gram, license_file):
            if previous == current:
                github.verify(TAG, path)
            else:
                github.put(TAG, path)
        if previous != current:
            if published and github.manifest(TAG, "model.json") != previous:
                raise ModelError("上传期间模型清单已改变，请重新检查版本")
            github.put(TAG, manifest, replace=published)
        if not published:
            github.promote(TAG, latest=False)
        if github.manifest(TAG, "model.json") != current:
            raise ModelError("发布后回读的模型清单与本地不一致")
        print(f"已校验 {github.repo} 的 {TAG} 模型 {version}、{license_file.name} 和 model.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--file", required=True, type=Path)
    parser.add_argument("--code", required=True, type=int)
    parser.add_argument("--version", required=True)
    parser.add_argument("--notice", required=True, type=Path)
    parser.add_argument("--create", action="store_true", help="首次创建模型发布")
    args = parser.parse_args()
    try:
        publish(args.file, args.code, args.version, args.notice, args.create)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        reason = str(error) if isinstance(error, ValueError) else type(error).__name__
        raise SystemExit(f"发布失败，{reason}") from None
