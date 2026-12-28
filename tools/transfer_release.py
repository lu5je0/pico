"""Private Android APK release destination. Use the installed transfer CLI for authentication."""
from contextlib import closing, nullcontext
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
from urllib.parse import urlsplit

import publish_model as model
from publish import MAX_MANIFEST, build_tools, check_version, sha256


# The frozen export build must remain reachable by clients with the old app ID.
EXPORT_MANIFEST_SHA256 = "b4ebf1146d5d5f8f02098fb2bb7cccff66488e4fbab80eba1ebbe8bf4c0c8c5e"


class MirrorError(ValueError):
    """Only static, safe-to-display messages belong here."""


def destination():
    state = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state")
    if not state.is_absolute():
        raise MirrorError("XDG_STATE_HOME 必须是绝对路径")
    directory = state / "pico/publish"
    try:
        fd = os.open(directory / "transfer-url.txt", os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid()
                or stat.S_IMODE(info.st_mode) != 0o600 or info.st_size > 2048):
            raise MirrorError("transfer-url.txt 必须是当前用户所有的 0600 普通文件")
        value = stream.read(2049).decode("ascii").removesuffix("\n")
    match = re.fullmatch(r"https://([A-Za-z0-9.-]+(?::[0-9]{1,5})?)/d/([A-Za-z0-9][A-Za-z0-9_-]{0,127})/", value)
    if (not match or urlsplit(value).port == 0 or not all(
            re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", label)
            for label in urlsplit(value).hostname.split("."))):
        raise MirrorError("transfer-url.txt 需要单行 HTTPS 固定下载目录地址")
    return Mirror(*match.groups()), directory / "model"


def names(apk, gram):
    code = gram["version_code"]
    return {"latest.json", apk["filename"], "model.json", f"NOTICE-{code}.txt",
            f"wanxiang-lts-zh-hans-{code}.gram"}


def copy_private(source, target, limit):
    if source.is_symlink() or not source.is_file() or not 0 < source.stat().st_size <= limit:
        raise MirrorError("本地模型、清单或说明文件缺失或大小无效")
    with source.open("rb") as src, target.open("xb") as dst:
        os.fchmod(dst.fileno(), 0o600)
        while block := src.read(model.CHUNK):
            if dst.tell() + len(block) > limit:
                raise MirrorError("模型文件在复制期间发生变化")
            dst.write(block)


def prepare_model(root, source, directory):
    copy_private(source / "model.json", directory / "model.json", MAX_MANIFEST)
    info = json.loads((directory / "model.json").read_bytes())
    if not isinstance(info, dict) or set(info) != {"version_code", "version_name", "size", "sha256", "signature"}:
        raise MirrorError("模型清单格式无效")
    model.signature(root, info, verify=True)
    code = info["version_code"]
    gram = directory / f"wanxiang-lts-zh-hans-{code}.gram"
    notice = directory / f"NOTICE-{code}.txt"
    copy_private(source / gram.name, gram, info["size"])
    copy_private(source / notice.name, notice, model.CHUNK)
    if gram.stat().st_size != info["size"] or sha256(gram) != info["sha256"]:
        raise MirrorError("模型文件与已签名清单不符")
    text = notice.read_text(encoding="utf-8")
    if not text.strip() or "\0" in text:
        raise MirrorError("模型说明文件无效")
    return info


def signer(root, path):
    result = subprocess.run([build_tools(root) / "apksigner", "verify", "--print-certs", path],
                            capture_output=True, check=True, timeout=90)
    certs = re.findall(rb"(?m)^Signer #\d+ certificate SHA-256 digest: ([0-9a-fA-F]{64})$", result.stdout)
    if not certs:
        raise MirrorError("无法确认 APK 签名证书")
    return sorted(certs)


class Mirror:
    def __init__(self, authority, bundle):
        self.authority, self.bundle = authority, bundle
        self.host = "https://" + authority
        self.path = f"/d/{bundle}/"

    def cli(self, *args):
        # The CLI treats non-TTY stdin as a file upload, ignoring positional
        # paths. Never inherit the user's terminal or forward its private output.
        master, slave = os.openpty()
        try:
            return subprocess.run(["transfer", *args], stdin=slave, capture_output=True,
                                  env=dict(os.environ, TRANSFER_HOST=self.host),
                                  check=True, timeout=900).stdout.decode("utf-8")
        finally:
            os.close(slave)
            os.close(master)

    def listing(self, files):
        data = self.cli("--info", self.bundle)
        links = re.findall(r"(?m)^[ \t]+下载[ \t]+(\S+)[ \t]*$", data)
        if (not re.search(rf"(?m)^文件数:[ \t]+{len(files)}[ \t]*$", data) or len(links) != len(files)
                or set(links) != {self.host + self.path + name for name in files}):
            raise MirrorError("固定目录内容不符，拒绝覆盖其他文件")

    def update(self, directory, files):
        if len(files) not in (5, 7) or {p.name for p in directory.iterdir()} != files:
            raise MirrorError("发布目录与已校验的文件列表不符")
        self.cli("--yes", "--update", self.bundle, *(directory / n for n in sorted(files)))

    def fetch(self, name, limit, target=None):
        # No credentials, automatic redirects, or in-memory copies of a large model.
        digest = hashlib.sha256()
        with closing(http.client.HTTPSConnection(self.authority, timeout=180)) as client:
            client.request("GET", self.path + name, headers={"Cache-Control": "no-cache"})
            res = client.getresponse()
            expected = res.length
            if res.status != 200 or (expected is not None and not 0 < expected <= limit):
                raise MirrorError("固定目录下载失败或文件过大")
            with target.open("xb") if target else nullcontext() as out:
                if target:
                    os.fchmod(out.fileno(), 0o600)
                count = 0
                while block := res.read(model.CHUNK):
                    count += len(block)
                    if count > limit:
                        raise MirrorError("回读数据超过大小限制")
                    digest.update(block)
                    if target:
                        out.write(block)
                if not count or (expected is not None and count != expected):
                    raise MirrorError("回读文件不完整")
        return digest.hexdigest()

    def verify(self, directory, files):
        self.listing(files)
        for name in sorted(files):
            path = directory / name
            if self.fetch(name, path.stat().st_size) != sha256(path):
                raise MirrorError("固定目录回读摘要不符")

    def snapshot(self, root, old, apk, gram, directory):
        for name in ("latest.json", "model.json"):
            self.fetch(name, MAX_MANIFEST, old / name)
        if sha256(old / "latest.json") != EXPORT_MANIFEST_SHA256:
            raise MirrorError("旧包导出版清单已改变")
        export = json.loads((old / "latest.json").read_bytes())
        if apk["version_code"] <= export["version_code"]:
            raise MirrorError("新包版本必须高于导出版")
        before = json.loads((old / "model.json").read_bytes())
        model.check_version(root, gram, before)
        if (old / "model.json").read_bytes() != (directory / "model.json").read_bytes():
            raise MirrorError("APK 发布必须保留原模型清单")
        files = names(export, before)
        try:
            self.listing(files)
            previous = export
        except MirrorError:
            self.fetch("pico.json", MAX_MANIFEST, old / "pico.json")
            previous = json.loads((old / "pico.json").read_bytes())
            check_version(apk, previous)
            files.update(("pico.json", previous["filename"]))
            self.listing(files)
        artifacts = {export["filename"]: export, previous["filename"]: previous,
                     f"wanxiang-lts-zh-hans-{before['version_code']}.gram": before}
        for name, info in artifacts.items():
            if (self.fetch(name, info["size"], old / name) != info["sha256"]
                    or (old / name).stat().st_size != info["size"]):
                raise MirrorError("原目录文件与清单不符")
        package = old / previous["filename"]
        if signer(root, package) != signer(root, directory / apk["filename"]):
            raise MirrorError("固定目录与本地 APK 的签名证书不一致")
        badging = subprocess.run([build_tools(root) / "aapt", "dump", "badging", package],
                                 capture_output=True, check=True, text=True, timeout=90).stdout
        matched = re.search(r"(?m)^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'", badging)
        if not matched or matched.groups() != (previous["package_name"], str(previous["version_code"]),
                                                previous["version_name"]):
            raise MirrorError("原 APK 的包名或版本与清单不一致")
        notice = f"NOTICE-{before['version_code']}.txt"
        digest = self.fetch(notice, model.CHUNK, old / notice)
        if digest != sha256(directory / notice):
            raise MirrorError("拒绝替换同一模型版本的说明文件")
        # Keep both app IDs updatable without ever offering one as an upgrade of the other.
        (directory / "latest.json").rename(directory / "pico.json")
        for name in ("latest.json", export["filename"]):
            (directory / name).hardlink_to(old / name)
        return files, previous == apk, export["filename"]

    def guard(self, directory, files):
        self.listing(files)
        for name in files.intersection({"latest.json", "model.json", "pico.json"}):
            if self.fetch(name, MAX_MANIFEST) != sha256(directory / name):
                raise MirrorError("固定目录已改变，拒绝覆盖")

    def publish(self, root, directory, apk, source):
        gram = prepare_model(root, source, directory)
        files = names(apk, gram)
        for name in ("latest.json", "model.json", f"NOTICE-{gram['version_code']}.txt"):
            data = (directory / name).read_bytes()
            if (self.authority.encode() in data or self.path.encode() in data
                    or (len(self.bundle) >= 8 and self.bundle.encode() in data)):
                raise MirrorError("拒绝发布含下载地址的清单或说明")
        with tempfile.TemporaryDirectory() as tmp:
            old = Path(tmp)
            previous, unchanged, frozen = self.snapshot(root, old, apk, gram, directory)
            files.update(("pico.json", frozen))
            if unchanged:
                return
            self.guard(old, previous)
            try:
                self.update(directory, files)
                self.verify(directory, files)
            except Exception:
                # A failed PUT may already have committed. Only restore the
                # verified snapshot if nobody else has changed either manifest.
                try:
                    self.guard(directory, files)
                    self.update(old, previous)
                    self.verify(old, previous)
                except Exception:
                    raise MirrorError("固定目录更新未确认，请检查目录后重试") from None
                raise MirrorError("固定目录回读失败，已恢复旧版本") from None


def publish_transfer(root, directory, apk):
    try:
        target = destination()
        if not target:
            raise MirrorError("未配置 transfer 固定目录，已停止发布")
        mirror, source = target
        mirror.publish(root, directory, apk, source)
        print("已回读校验 transfer 中的 APK 和更新清单，模型及其说明保持不变")
    except MirrorError:
        raise
    except Exception:
        # CLI errors can contain the upload command, a token or the full URL.
        raise MirrorError("固定目录发布失败，请检查本地配置、签名和 transfer 授权") from None
