#!/usr/bin/env bash
# Linux x86-64 host, NDK r28c. Uses upstream's offline libghostty-vt release build.
set -euo pipefail
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the unpacked Android NDK r28c}"
export ANDROID_NDK_HOME="$(realpath "$ANDROID_NDK_HOME")"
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
for abi in arm64-v8a x86_64; do
  arch=$abi
  if [[ $abi == arm64-v8a ]]; then arch=aarch64; fi
  export ZIG_LOCAL_CACHE_DIR="$root/cache-$abi"
  "$root/zig-x86_64-linux-0.17.1/zig" build --system ../libghostty-vt-1.1.0-deps \
      --prefix "../out-$abi" -Dtarget="$arch-linux-android.26" -Dcpu=baseline \
      -Doptimize=ReleaseSmall -Dsimd=false -Dstrip=true -j8
  install -Dm644 "$root/out-$abi/lib/libghostty-vt.a" "$dest/$abi/libghostty-vt.a"
done
cp -R include LICENSE "$dest/"
