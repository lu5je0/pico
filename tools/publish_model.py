#!/usr/bin/env python3
"""独立发布 pico 万象模型。仅首次使用 --create，后续沿用 model-url.txt。"""
import argparse
import base64
import fcntl
import hashlib
from http.client import HTTPException
import json
import os
from pathlib import Path
import pty
import re
import struct
import subprocess
import tempfile
from urllib.request import Request, build_opener

from publish import NoRedirect, bundle_id, fetch
from release import ANDROID_RELEASES, ROOT, write_manifest

MODEL = "wanxiang-lts-zh-hans.gram"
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
    for path in (source, notice):
        if not path.is_file() or path.resolve().is_relative_to((root / ".signing").resolve()):
            raise ModelError("模型或说明文件路径无效")
    if not 0 < notice.stat().st_size <= CHUNK:
        raise ModelError("说明文件为空或超过 1 MiB")
    text = notice.read_bytes()
    if not text.decode("utf-8").strip() or b"\0" in text:
        raise ModelError("需要 UTF-8 说明文件")
    (directory / "NOTICE.txt").write_bytes(text)
    size = source.stat().st_size
    if not 44 < size <= LIMIT:
        raise ModelError("模型大小无效，最大 512 MiB")
    sha = hashlib.sha256()
    with source.open("rb") as src, (directory / MODEL).open("xb") as dst:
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


def destination(app, base):
    if app.split("/d/")[0] != base.split("/d/")[0] or bundle_id(app).lower() == bundle_id(base).lower():
        raise ModelError("模型目录必须与 APK 目录同站且使用不同的目录 ID")
    return base


def check_version(root, current, previous):
    if not isinstance(previous, dict) or previous.keys() != current.keys():
        raise ModelError("目标目录缺少有效的 pico 模型清单")
    signature(root, previous, verify=True)
    if previous["version_code"] > current["version_code"]:
        raise ModelError("拒绝降级万象模型")
    if previous["version_code"] == current["version_code"] and previous != current:
        raise ModelError("拒绝替换同一版本的模型，请递增版本号")


def upload(app, base, directory):
    host = app.split("/d/")[0]
    cmd = ["transfer", "--yes", "--entry", "none", "--expire", "never", "--bundle-name", "pico 万象模型"]
    if base:
        cmd.extend(["--update", bundle_id(destination(app, base))])
    # transfer 在非终端 stdin 下会忽略文件参数。固定上传站点，避免使用其他站点的同名目录。
    master, slave = pty.openpty()
    try:
        result = subprocess.run([*cmd, str(directory)], env=dict(os.environ, TRANSFER_HOST=host),
                                stdin=slave, capture_output=True, timeout=900)
    finally:
        os.close(slave)
        os.close(master)
    links = re.findall(rb"^Index link:[ \t]+(https://\S+)", result.stdout, re.MULTILINE)
    if result.returncode or len(links) != 1 or not links[0].startswith((host + "/v/").encode()):
        raise ModelError("transfer 未返回有效的模型目录")
    new_base = destination(app, links[0].decode("ascii").replace("/v/", "/d/", 1))
    if base and new_base != base:
        raise ModelError("transfer 返回的目录与原模型目录不符")
    return new_base


def verify_uploaded(base, directory, current):
    for name in ("model.json", "NOTICE.txt"):
        if fetch(base + name, CHUNK) != (directory / name).read_bytes():
            raise ModelError(f"发布后回读 {name} 与本地不符")
    request = Request(base + MODEL, headers={"Cache-Control": "no-cache", "Accept-Encoding": "identity"})
    size = 0
    sha = hashlib.sha256()
    with build_opener(NoRedirect).open(request, timeout=90) as response:
        if response.status != 200:
            raise ModelError("回读模型响应异常")
        while data := response.read(CHUNK):
            size += len(data)
            if size > current["size"]:
                raise ModelError("回读模型超出预期大小")
            sha.update(data)
    if size != current["size"] or sha.hexdigest() != current["sha256"]:
        raise ModelError("回读模型大小或 SHA-256 不匹配")


def publish(source, code, version, notice, create=False, root=ROOT):
    path = root / ANDROID_RELEASES / "model-url.txt"
    with (root / ANDROID_RELEASES / "update-url.txt").open(encoding="utf-8") as app_config, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(app_config, fcntl.LOCK_EX)
        app = app_config.read().strip()
        bundle_id(app)
        if path.is_symlink() or (create and path.exists()):
            raise ModelError("已有模型目录或链接，拒绝覆盖")
        if not create and not path.is_file():
            raise ModelError("尚未配置 model-url.txt，首次发布请用 --create")
        base = None if create else destination(app, path.read_text(encoding="utf-8").strip())
        directory = Path(tmp)
        current = stage(root, directory, source, code, version, notice)
        if base:
            check_version(root, current, json.loads(fetch(base + "model.json")))
        new_base = upload(app, base, directory)
        verify_uploaded(new_base, directory, current)
        if create:
            # 整体写入且禁止覆盖其他进程刚创建的配置。
            with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, encoding="utf-8") as config:
                config.write(new_base + "\n")
                config.flush()
                os.fsync(config.fileno())
                os.link(config.name, path)
        print(f"已发布并校验万象模型 {version}、NOTICE.txt 和 model.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--file", required=True, type=Path)
    parser.add_argument("--code", required=True, type=int)
    parser.add_argument("--version", required=True)
    parser.add_argument("--notice", required=True, type=Path)
    parser.add_argument("--create", action="store_true")
    args = parser.parse_args()
    try:
        publish(args.file, args.code, args.version, args.notice, args.create)
    except (OSError, HTTPException, subprocess.SubprocessError, ValueError) as error:
        # transfer 的输出、下载地址及签名工具返回内容都不应写入日志。
        reason = str(error) if isinstance(error, ModelError) else type(error).__name__
        raise SystemExit(f"发布失败，{reason}") from None
