#!/usr/bin/env bash
# Build desktop-only archives for glibc on an x86_64 Linux host with
# GNU binutils and llvm-objcopy (override its path with LLVM_OBJCOPY).
# Reuse the same release archives as third_party/ghostty/rebuild.sh.
set -euo pipefail
dest="$(cd "$(dirname "$0")" && pwd)"
cache="${RELAY_VT_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/relay-ssh/libghostty-vt-1.1.0}"
mkdir -p "$cache"
cache="$(realpath "$cache")"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
fetch() {
    local url=$1 file=$cache/$2 digest=$3
    if [[ ! -f $file ]]; then
        curl -fsSL --retry 3 "$url" -o "$work/$2"
        printf '%s  %s\n' "$digest" "$work/$2" | sha256sum --check
        mv "$work/$2" "$file"
    fi
    printf '%s  %s\n' "$digest" "$file" | sha256sum --check
    tar -xf "$file" -C "$work"
}
base=https://release.files.ghostty.org/libghostty-vt/1.1.0
fetch "$base/libghostty-vt-1.1.0.tar.gz" libghostty-vt-1.1.0.tar.gz e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
fetch "$base/libghostty-vt-1.1.0-deps.tar.gz" libghostty-vt-1.1.0-deps.tar.gz a4165a3ad16193a0740eb77d1b1379d43cfd90f42d42a89bf74ce21794eb5ac8
fetch https://ziglang.org/download/0.17.1/zig-x86_64-linux-0.17.1.tar.xz zig.tar.xz 3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
export ZIG_GLOBAL_CACHE_DIR="$cache/global"
pack_archive() (
    local input=$1 out=$2 member
    mkdir -p "$out"
    cd "$out"
    # Zig archives use absolute cache paths for member names. Keep just the
    # basename and the arithmetic intrinsics needed by this target. Otherwise
    # compiler_rt's weak memcpy, memset and math symbols override glibc's
    # optimized routines for the entire Rust executable.
    while IFS= read -r member; do
        ar pP "$input" "$member" > "${member##*/}"
    done < <(ar t "$input")
    nm -u ghostty-vt-static_zcu.o | awk '$2 ~ /^__/ { print $2 }' > intrinsics
    "${LLVM_OBJCOPY:-llvm-objcopy}" --keep-global-symbols=intrinsics compiler_rt.o
    # AArch64's Zig object can also contain a private memset implementation.
    if nm --defined-only ghostty-vt-static_zcu.o | grep -E ' W memset$'; then
        "${LLVM_OBJCOPY:-llvm-objcopy}" --localize-symbol=memset ghostty-vt-static_zcu.o
    fi
    "$work/zig-x86_64-linux-0.17.1/zig" ar rcs libghostty-vt.a *.o
)
cd "$work/libghostty-vt-1.1.0"
# Without libc Wuffs exports weak hidden calloc/free stubs. A normal Linux
# desktop executable can resolve its allocator to those stubs instead of glibc.
sed -i 's/\.link_libc = if (cfg.simd) true else null,/\.link_libc = true,/' src/build/GhosttyZig.zig
grep -q '\.link_libc = true,' src/build/GhosttyZig.zig
for arch in x86_64 aarch64; do
    export ZIG_LOCAL_CACHE_DIR="$cache/cache-desktop-$arch"
    "$work/zig-x86_64-linux-0.17.1/zig" build --system ../libghostty-vt-1.1.0-deps \
        --prefix "../out-$arch" -Dtarget="$arch-linux-gnu" -Dcpu=baseline \
        -Doptimize=ReleaseSmall -Dsimd=false -Dstrip=true -j4
    pack_archive "$work/out-$arch/lib/libghostty-vt.a" "$work/packed-$arch"
    lib="$work/packed-$arch/libghostty-vt.a"
    if nm --defined-only "$lib" | grep -E ' [TW] (free|calloc|malloc|realloc|memcpy|memset)$'; then
        echo "Unexpected libc symbols in $lib" >&2
        exit 1
    fi
    install -Dm644 "$lib" "$dest/$arch-linux-gnu/libghostty-vt.a"
done
