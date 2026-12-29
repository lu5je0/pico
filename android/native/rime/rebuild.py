#!/usr/bin/env python3
"""Rebuild the two Android libRime libraries. No APK build or publishing."""
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import argparse
import hashlib
import os
import re
import shutil
import subprocess
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
JNI_LIBS = HERE.parents[1] / "build/generated/jniLibs"
ABIS = ("arm64-v8a", "x86_64")
SOURCES = [
    # checkout path, GitHub repository, immutable commit, SHA-256 of the GitHub source archive
    ("librime", "rime/librime", "56737cd29a4d393a104a2098ece3697aa2810465",
     "813aebfdf043fb09f703fefb9fd03b36907c49b42dcb7124d020c165186f276a"),
    ("librime-octagram", "lotem/librime-octagram", "bd12863f45fbbd5c7db06d5ec8be8987b10253bf",
     "b76d1d01375dffea9ef3052f092eaffe6c67b3e802510cf5ceb4c184b30c311d"),
    ("snappy", "google/snappy", "9c28114a38866f6deeaa826db918293bc28ae410",
     "4371172392f382befcad0faccbf302ea9601b7a787db49f1c0744431feff3224"),
    ("librime/deps/leveldb", "google/leveldb", "bb74ef739973a70ca9f0d90788a1da89b788c0ad",
     "fa5cad533bef27fb0d693c10fe14b40c4b920813340d7c8aeccfa17c4fd2a73d"),
    ("librime/deps/marisa-trie", "s-yata/marisa-trie", "3e87d53b78e15f2f43783d5e376561a8c9722051",
     "c24516edc43be8049ef4e23e50a574d4670036fe3595c49c0f01d4d87ce58f57"),
    ("librime/deps/yaml-cpp", "jbeder/yaml-cpp", "56e3bb550c91fd7005566f19c079cb7a503223cf",
     "b8e01ea231a96d6984b0795f225281d1e9989f40ccd589568a051450f41e9151"),
    ("librime/deps/opencc", "BYVoid/OpenCC", "025f371dc76b598d77384fbdab90c937471844d8",
     "8b27931630abab1136b7c3ee920e4a95e78cb84a3cab4670198172bc82104844"),
]


def fetch(item):
    path, repo, commit, sha256 = item
    archive = cache / (Path(path).name + ".tgz")
    if not archive.exists():
        if args.offline:
            raise FileNotFoundError(f"Missing offline Rime source: {archive}")
        with tempfile.TemporaryDirectory(dir=cache) as staging:
            tmp = Path(staging) / archive.name
            subprocess.run(["curl", "-fsSL", "--retry", "3", "--max-time", "180", "-o", tmp,
                            f"https://codeload.github.com/{repo}/tar.gz/{commit}"], check=True)
            if hashlib.sha256(tmp.read_bytes()).hexdigest() != sha256:
                raise RuntimeError(f"Digest mismatch for {repo}@{commit}")
            os.replace(tmp, archive)
        return archive
    with archive.open("rb") as stream:
        if hashlib.file_digest(stream, "sha256").hexdigest() != sha256:
            raise RuntimeError(f"Digest mismatch for {archive}")
    return archive


def configure_octagram(source):
    # A non-null grammar switches Rime's Poet to beam search and changes its
    # scoring, even if the optional database is missing. Leave vanilla Rime
    # in charge until a translator can actually open the downloaded model.
    path = source / "librime-octagram/src/octagram.cc"
    text = path.read_text()
    original = "  return new Octagram(config, this);"
    if text.count(original) != 1:
        raise RuntimeError("Octagram factory changed. Recheck the optional-model patch.")
    path.write_text(text.replace(original, """  // PawSSH, 2026-12-27: preserve standard Rime scoring without a model.
  string language;
  if (!config || !config->GetString("grammar/language", &language) ||
      language.empty() || !GetDb(language))
    return nullptr;
  return new Octagram(config, this);"""))


def build(abi):
    out = work / abi
    subprocess.run([
        "cmake", "-S", source, "-B", out, "-G", "Ninja", "-DCMAKE_BUILD_TYPE=MinSizeRel",
        f"-DCMAKE_TOOLCHAIN_FILE={ndk}/build/cmake/android.toolchain.cmake",
        "-DANDROID_PLATFORM=android-26", f"-DANDROID_ABI={abi}", "-DANDROID_STL=c++_static",
        f"-DBOOST_HEADERS={boost}",
    ], check=True)
    subprocess.run(["cmake", "--build", out, "--parallel", str(args.jobs), "--target", "rime"],
                   check=True)
    lib = out / "librime.so"
    elf = subprocess.check_output(["readelf", "-W", "-h", "-l", "-s", "-d", lib], text=True,
                                  env={**os.environ, "LC_ALL": "C"})
    machine = {"arm64-v8a": "AArch64", "x86_64": "Advanced Micro Devices X86-64"}[abi]
    if not re.search(r"Machine:\s+" + re.escape(machine) + "$", elf, re.M):
        raise RuntimeError(f"{abi}: wrong ELF architecture")
    binary = lib.read_bytes()
    if not all(key + b"\0" in binary for key in (b"octagram", b"grammar/language", b"gram_db")):
        raise RuntimeError(f"{abi}: missing Octagram module or model loader")
    loads = [line.split()[-1] for line in elf.splitlines() if line.lstrip().startswith("LOAD ")]
    if not loads or any(int(align, 16) < 16384 for align in loads):
        raise RuntimeError(f"{abi}: LOAD segment not aligned to 16 KiB")
    if not re.search(r"FUNC\s+GLOBAL\s+DEFAULT\s+\d+\s+rime_get_api$", elf, re.M):
        raise RuntimeError(f"{abi}: expected rime_get_api")
    if set(re.findall(r"\(NEEDED\).*?\[(.*?)\]", elf)) - {"libc.so", "libm.so", "libdl.so", "liblog.so"}:
        raise RuntimeError(f"{abi}: unexpected shared dependencies")
    return lib


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path,
                        default=os.environ.get("PICO_RIME_CACHE", Path.home() / ".cache/pico/rime-1.17.0"))
    parser.add_argument("--output", type=Path, default=JNI_LIBS)
    parser.add_argument("-j", "--jobs", type=int, default=8, help="concurrent compiler jobs")
    parser.add_argument("--offline", action="store_true", help="Only use previously downloaded sources")
    args = parser.parse_args()
    ndk = Path(os.environ["ANDROID_NDK_HOME"]).resolve()
    boost = Path(os.environ["BOOST_HEADERS"]).resolve()
    if not (boost / "boost/regex.hpp").exists():
        parser.error("BOOST_HEADERS must point to the directory containing boost/regex.hpp")
    cache = args.cache.resolve()
    cache.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(prefix="relay-rime-") as temp:
        work = Path(temp)
        source = work / "src"
        source.mkdir()
        with ThreadPoolExecutor(max_workers=4) as pool:
            archives = list(pool.map(fetch, SOURCES))
        for (path, *_), archive in zip(SOURCES, archives):
            with tarfile.open(archive) as tar:
                name = tar.next().name.split("/")[0]
                tar.extractall(work, filter="data")
            target = source / path
            target.parent.mkdir(parents=True, exist_ok=True)
            # GitHub may include an empty directory in place of a submodule.
            (work / name).replace(target)
        if (HERE / "include/rime_api.h").read_bytes() != (source / "librime/src/rime_api.h").read_bytes():
            raise RuntimeError("The checked-in C API header differs from the pinned sources")
        configure_octagram(source)
        for path in ("CMakeLists.txt", "exports.map"):
            shutil.copyfile(HERE / path, source / path)
        binaries = [build(abi) for abi in ABIS]
        for abi, lib in zip(ABIS, binaries):
            dest = args.output / abi / "librime.so"
            dest.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(lib, dest)
            print(f"{hashlib.sha256(lib.read_bytes()).hexdigest()}  {dest}")
