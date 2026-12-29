#!/usr/bin/env python3
"""Verify the client payloads against this checkout. No network or device needed."""
import argparse
import hashlib
import json
import mmap
from pathlib import Path
import sys
import zipfile

from release import ROOT

ANDROID_LIBS = {
    f"lib/{abi}/lib{name}.so"
    for abi in ("arm64-v8a", "x86_64")
    for name in ("pico_gpui", "picocore", "picoime", "picotermux", "picovt", "rime")
}


def check_libraries(origin, names):
    actual = {name for name in names if name.startswith("lib/") and name.endswith(".so")}
    if actual != ANDROID_LIBS:
        raise ValueError(f"{origin}: missing {sorted(ANDROID_LIBS - actual)}, "
                         f"unexpected {sorted(actual - ANDROID_LIBS)}")


def tree(base):
    if not base.is_dir():
        raise FileNotFoundError(base)
    for child in sorted(base.iterdir()):
        if child.is_symlink():
            raise ValueError(f"unexpected symlink in packaged resources: {child}")
        if child.is_dir():
            yield from tree(child)
        elif child.is_file():
            yield child


def android_files():
    entries = {}
    for origin, prefix in (
        ("android/src/main/assets", "assets"),
        ("shared/assets", "assets"),
        ("server/assets", "assets"),
        ("android/build/generated/jniLibs", "lib"),
    ):
        base = ROOT / origin
        for file in tree(base):
            name = f"{prefix}/{file.relative_to(base).as_posix()}"
            if name in entries:
                raise ValueError(f"duplicate resource: {entries[name]} and {file}")
            entries[name] = file
    return entries


def digest(stream):
    return hashlib.file_digest(stream, "sha256").hexdigest()


def check_apk(file, entries):
    check_libraries("generated JNI libraries", entries)
    with zipfile.ZipFile(file) as apk:
        names = apk.namelist()
        if len(names) != len(set(names)):
            raise ValueError(f"{file}: duplicate ZIP entries")
        check_libraries(file, names)
        for name, source in entries.items():
            with apk.open(name) as packaged, source.open("rb") as expected:
                if digest(packaged) != digest(expected):
                    raise ValueError(f"{name} does not match {source}")
    print(f"{file.name}: {len(entries)} Android assets and JNI libraries verified")


def check_desktop(file):
    sources = [
        ROOT / "shared/assets/JetBrainsMonoNLNerdFontMono-Regular.ttf",
        ROOT / "desktop/assets/panel.svg",
        *tree(ROOT / "server/assets/relay"),
    ]
    with file.open("rb") as handle, mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ) as binary:
        for source in sources:
            data = source.read_bytes()
            if not data or binary.find(data) < 0:
                raise ValueError(f"{file}: missing or outdated {source}")
    print(f"{file.name}: {len(sources)} embedded desktop resources verified")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apk", type=Path, help="signed release APK")
    parser.add_argument("--desktop", type=Path, help="desktop executable")
    args = parser.parse_args()
    if not args.apk and not args.desktop:
        dist = ROOT / "dist"
        manifest = json.loads((dist / "latest.json").read_text())
        version = manifest["version_name"]
        if manifest["filename"] != f"pico-{version}.apk" or "/" in version:
            raise ValueError("unexpected update filename")
        args.apk = dist / manifest["filename"]
        with args.apk.open("rb") as stream:
            if digest(stream) != manifest["sha256"] or args.apk.stat().st_size != manifest["size"]:
                raise ValueError(f"{args.apk}: does not match latest.json")
        args.desktop = dist / "pico"
    if args.apk:
        check_apk(args.apk, android_files())
    if args.desktop:
        check_desktop(args.desktop)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, ValueError, OSError, zipfile.BadZipFile) as error:
        sys.exit(f"artifact verification failed: {error}")
