#!/usr/bin/env bash
# Build Linux and macOS archives on an x86_64 Linux host with GNU binutils,
# patch, llvm-objcopy and llvm-nm (override with LLVM_OBJCOPY and LLVM_NM).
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
zig="$work/zig-x86_64-linux-0.17.1/zig"
objcopy="$(command -v "${LLVM_OBJCOPY:-llvm-objcopy}")"
llvm_nm="${LLVM_NM:-$(dirname "$objcopy")/llvm-nm}"
pack_linux() (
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
    "$objcopy" --keep-global-symbols=intrinsics compiler_rt.o
    # AArch64's Zig object can also contain a private memset implementation.
    if nm --defined-only ghostty-vt-static_zcu.o | grep -E ' W memset$'; then
        "$objcopy" --localize-symbol=memset ghostty-vt-static_zcu.o
    fi
    "$zig" ar rcs libghostty-vt.a *.o
    nm --defined-only libghostty-vt.a > symbols
)
pack_macos() (
    mkdir -p "$2"
    cd "$2"
    "$zig" ar x "$1"
    chmod u+rw *.o
    # Mach-O does not support --keep-global-symbols. Give compiler_rt's
    # private libc/libm definitions distinct names so callers use libSystem.
    "$llvm_nm" --defined-only -j compiler_rt.o | awk '/^_[^_]/ { print $1, "_zig" $1 }' > renames
    "$objcopy" --redefine-syms=renames compiler_rt.o
    "$zig" ar rcs libghostty-vt.a *.o
    "$llvm_nm" --defined-only libghostty-vt.a > symbols
)
cd "$work/libghostty-vt-1.1.0"
# Use the same file policy and exact-sized reads in both desktop builds.
# Linking libc also prevents Wuffs allocator stubs from overriding glibc.
cp "$dest/../../shared/kitty_file.c" pico_kitty_file.c
patch --batch --fuzz=0 -p1 < "$dest/../../shared/kitty-image-io.patch"
cp "$dest/../../shared/kitty_base64.c" pico_kitty_base64.c
patch --batch --fuzz=0 -p1 < "$dest/../../shared/kitty-direct.patch"
for target in x86_64-linux-gnu aarch64-linux-gnu aarch64-macos x86_64-macos; do
    export ZIG_LOCAL_CACHE_DIR="$cache/cache-desktop-$target"
    "$zig" build --system ../libghostty-vt-1.1.0-deps \
        --prefix "../out-$target" -Dtarget="$target" -Dcpu=baseline \
        -Doptimize=ReleaseFast -Dsimd=false -Dstrip=true -j4
    input="$work/out-$target/lib/libghostty-vt.a"
    out="$work/packed-$target"
    case $target in
        *-linux-gnu) pack_linux "$input" "$out" ;;
        *-macos) pack_macos "$input" "$out" ;;
    esac
    if grep -E ' [TW] _?(free|calloc|malloc|realloc|memcpy|memset)$' "$out/symbols"; then
        echo "Unexpected libc symbols in $target" >&2
        exit 1
    fi
    install -Dm644 "$out/libghostty-vt.a" "$dest/$target/libghostty-vt.a"
done
