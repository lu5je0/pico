#!/usr/bin/env python3
"""Build the offline Wanxiang Rime profile. No personal dictionary files are read."""

import argparse
import hashlib
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import zipfile

import yaml

HERE = Path(__file__).resolve().parent
ANDROID_MAIN = HERE.parents[1] / "src/main"
ASSETS = ANDROID_MAIN / "assets"
VERSION = "18.4.2"
URL = f"https://github.com/amzxyz/rime-wanxiang/releases/download/v{VERSION}/rime-wanxiang-base.zip"
DIGEST = "34f4fcb80f1cb0a4381f360ab10f22492577b0021f7948a1465b5a5b6de17b84"
TABLES = ("zi", "jichu", "cuoyin", "duoyin", "diming", "mingren", "yiren")
FILES = ("default.yaml", "wanxiang.schema.yaml", "wanxiang.table.bin",
         "wanxiang.reverse.bin", "wanxiang.prism.bin")
EPOCH = 1798027200  # Give Rime's build info a stable input timestamp.


def write_yaml(path, data):
    path.write_text(yaml.safe_dump(data, allow_unicode=True, sort_keys=False), encoding="utf8")


def prepare(archive, shared):
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != DIGEST:
            raise ValueError("万象基础版压缩包 SHA-256 校验失败")
    with zipfile.ZipFile(archive) as package:
        for name in ["wanxiang.dict.yaml", *(f"dicts/{table}.dict.yaml" for table in TABLES)]:
            package.extract(name, shared)
        base = yaml.safe_load(package.read("wanxiang.schema.yaml"))
        defaults = yaml.safe_load(package.read("default.yaml"))
        algebra = yaml.safe_load(package.read("wanxiang_algebra.yaml"))["base"]["全拼"]["__append"]
        punctuation = yaml.safe_load(package.read("wanxiang_symbols.yaml"))["symbol_table"]

    # Match the user's rime_ice.custom.yaml and WeTypeX settings. Derive only
    # after Wanxiang has produced tone-free readings. Keep n/l and r/l distinct.
    fuzzy = ["derive/^([zcs])h/$1/", "derive/^([zcs])([^h])/$1h$2/"]
    for short in ("an", "en", "in", "ian", "uan", "on"):
        fuzzy.extend((f"derive/{short}g$/{short}/", f"derive/{short}$/{short}g/"))
    position = algebra.index(r"derive/(.+)(\d)/$1/") + 1
    algebra[position:position] = fuzzy

    menu = {"page_size": 8}
    write_yaml(shared / "default.yaml", {
        "config_version": VERSION, "menu": menu, "schema_list": defaults["schema_list"]
    })
    schema = base["schema"]
    schema.pop("dependencies")
    schema.update(description="万象拼音全拼 · PawSSH", version=VERSION)
    # Only retain the upstream components for inline Chinese input. Keyboard
    # switching, candidate paging and terminal control keys belong to Android.
    engine = base["engine"]
    for key, names in engine.items():
        engine[key] = [item for item in names if not item.startswith("lua_") and "@" not in item
                       and item not in {"recognizer", "matcher", "key_binder", "ascii_composer"}]
    speller = base["speller"]
    alphabet = "abcdefghijklmnopqrstuvwxyz"
    speller.update(alphabet=alphabet, initials=alphabet, algebra=algebra)
    translator = base["translator"]
    translator.update(spelling_hints=0, always_show_comments=False,
                      enable_user_dict=False, enable_sentence=True, enable_correction=True)
    translator.pop("comment_format", None)
    write_yaml(shared / "wanxiang.schema.yaml", {
        "schema": schema, "menu": menu, "switches": base["switches"][:3], "engine": engine,
        "translator": translator, "speller": speller, "punctuator": punctuation,
        "grammar": base["grammar"],
        "editor": base["editor"], "navigator": base["navigator"],
    })
    for path in shared.rglob("*.yaml"):
        os.utime(path, (EPOCH, EPOCH))


def android_prism(adb, work, shared, compiled):
    """Regenerate a current index from the host-built table without shipping raw dictionaries."""
    ndk = Path(os.environ["ANDROID_NDK_HOME"])
    compiler = ndk / "toolchains/llvm/prebuilt/linux-x86_64/bin/x86_64-linux-android26-clang"
    lib = HERE.parents[1] / "build/generated/jniLibs/x86_64"
    tools = work / "android"
    tools.mkdir()
    for name in ("compile", "smoke"):
        subprocess.run([compiler, "-std=c11", "-I", HERE.parent / "rime/include", HERE / f"{name}.c",
                        "-L", lib, "-lrime", "-o", tools / name], check=True)
    remote = "/data/local/tmp/relay-wanxiang-" + secrets.token_hex(8)

    def run(*args):
        subprocess.run([adb, *args], check=True)

    run("shell", f"mkdir {remote} && mkdir {remote}/shared {remote}/user")
    try:
        run("push", tools / "compile", tools / "smoke", lib / "librime.so", f"{remote}/")
        run("push", "-a", shared / "default.yaml", shared / "wanxiang.schema.yaml", compiled,
            f"{remote}/shared/")
        run("shell", f"cd {remote} && chmod 700 compile smoke && export LD_LIBRARY_PATH={remote} "
                     f"&& ./compile {remote}/shared {remote}/user {remote}/shared/build "
                     f"&& ./smoke {remote}/shared {remote}/user")
        run("pull", f"{remote}/shared/build/wanxiang.prism.bin", compiled / "wanxiang.prism.bin")
    finally:
        run("shell", f"rm -rf {remote}")


def build(archive, deployer, assets, adb=None):
    target = assets / "rime" / "wanxiang.zip"
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="wanxiang-", dir=target.parent) as tmp:
        work = Path(tmp)
        if archive is None:
            archive = work / "base.zip"
            subprocess.run(["curl", "-fLsS", "--retry", "3", URL, "-o", archive], check=True)
        shared, user, compiled = work / "shared", work / "user", work / "shared/build"
        user.mkdir()
        compiled.mkdir(parents=True)
        prepare(archive, shared)
        subprocess.run([deployer, "--build", user, shared, compiled], cwd=work, check=True)
        version = yaml.safe_load((compiled / "default.yaml").read_bytes())["__build_info"]["rime_version"]
        if str(version) != "1.17.0":
            raise ValueError(f"需要 librime 1.17.0，当前为 {version}")
        if adb:
            android_prism(adb, work, shared, compiled)
        with (compiled / "wanxiang.prism.bin").open("rb") as prism:
            if prism.read(16) != b"Rime::Prism/5.0\x00":
                raise ValueError("Android 引擎需要 Prism 5.0，使用 --android-adb 指定测试模拟器的 adb")
        with zipfile.ZipFile(work / "data.zip", "w") as output:
            for name in FILES:
                data = compiled / name
                info = zipfile.ZipInfo(f"build/{name}", date_time=(2026, 12, 23, 12, 0, 0))
                info.compress_type = zipfile.ZIP_DEFLATED
                with data.open("rb") as source, output.open(info, "w") as destination:
                    shutil.copyfileobj(source, destination, 1024 * 1024)
        os.replace(work / "data.zip", target)
    license_file = assets / "licenses" / "wanxiang.txt"
    license_file.parent.mkdir(parents=True, exist_ok=True)
    license_file.write_bytes((HERE / "NOTICE").read_bytes() + b"\n" + (HERE / "LICENSE").read_bytes())
    with target.open("rb") as stream:
        print(hashlib.file_digest(stream, "sha256").hexdigest(), target)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, help="已下载的 rime-wanxiang-base.zip")
    parser.add_argument("--deployer", default="rime_deployer")
    parser.add_argument("--assets", type=Path, default=ASSETS)
    parser.add_argument("--android-adb", help="在专用 x86_64 模拟器内使用 APK 同款引擎重建并验证拼写索引")
    args = parser.parse_args()
    build(args.archive, args.deployer, args.assets.resolve(), args.android_adb)
