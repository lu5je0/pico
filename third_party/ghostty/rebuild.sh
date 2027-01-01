#!/usr/bin/env bash
# Linux x86-64 host. Only the Android targets need NDK r28c.
set -euo pipefail
case "${1:-}" in
  ""|--linux-only|--android-only) ;;
  *) echo "Usage: $0 [--linux-only|--android-only]" >&2; exit 2 ;;
esac
if [[ ${1:-} != --linux-only ]]; then
  : "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the unpacked Android NDK r28c}"
  ANDROID_NDK_HOME="$(realpath "$ANDROID_NDK_HOME")"
  export ANDROID_NDK_HOME
fi
dest="$(cd "$(dirname "$0")" && pwd)"
work="${RELAY_VT_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/relay-ssh/libghostty-vt-1.1.0}"
mkdir -p "$work"
cd "$work"
base=https://release.files.ghostty.org/libghostty-vt/1.1.0
fetch() {
  local url=$1 file=$2 sha=$3
  if ! [[ -f $file ]]; then curl --retry 3 -fLsS "$url" -o "$file.tmp"; mv "$file.tmp" "$file"; fi
  printf '%s  %s\n' "$sha" "$file" | sha256sum --check
}
fetch "$base/libghostty-vt-1.1.0.tar.gz" libghostty-vt-1.1.0.tar.gz e6bc7f1299b57c74c61fbf8d8a05cc102974d0a848731dae568bb7a362eee570
fetch "$base/libghostty-vt-1.1.0-deps.tar.gz" libghostty-vt-1.1.0-deps.tar.gz a4165a3ad16193a0740eb77d1b1379d43cfd90f42d42a89bf74ce21794eb5ac8
fetch https://ziglang.org/download/0.17.1/zig-x86_64-linux-0.17.1.tar.xz zig.tar.xz 3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a
tar -xzf libghostty-vt-1.1.0.tar.gz
tar -xzf libghostty-vt-1.1.0-deps.tar.gz
tar -xJf zig.tar.xz
root=$PWD
export ZIG_GLOBAL_CACHE_DIR="$root/global"
cd libghostty-vt-1.1.0
build_vt() {
  local abi=$1 target
  case "$abi" in
    arm64-v8a) target=aarch64-linux-android.26 ;;
    x86_64) target=x86_64-linux-android.26 ;;
    linux-*) target="${abi#linux-}-linux-musl" ;;
  esac
  export ZIG_LOCAL_CACHE_DIR="$root/cache-$abi"
  "$root/zig-x86_64-linux-0.17.1/zig" build --system ../libghostty-vt-1.1.0-deps \
      --prefix "../out-$abi" -Dtarget="$target" -Dcpu=baseline \
      -Doptimize=ReleaseSmall -Dsimd=false -Dstrip=true -j8
  install -Dm644 "$root/out-$abi/lib/libghostty-vt.a" "$dest/$abi/libghostty-vt.a"
}
# The server's passive screen mirror disables graphics. Build it from the
# original library, then apply the shared graphics changes for Android.
if [[ ${1:-} != --android-only ]]; then
  build_vt linux-x86_64
  build_vt linux-aarch64
fi
if [[ ${1:-} != --linux-only ]]; then
  cp "$dest/../../shared/kitty_base64.c" pico_kitty_base64.c
  patch --batch --fuzz=0 -p1 < "$dest/../../shared/kitty-direct.patch"
  build_vt arm64-v8a
  build_vt x86_64
fi
cp -R include LICENSE "$dest/"
