#!/usr/bin/env bash
# Native extraction installs this PIE with executable permission.
set -euo pipefail
cd "$(dirname "$0")/.."
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}/ndk/28.2.13676358}}
tools="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
[[ -x $tools/clang ]] || { echo '请设置 ANDROID_NDK_HOME，使用 NDK r28c' >&2; exit 1; }
if [[ $# == 0 ]]; then set -- arm64-v8a x86_64; fi
for abi in "$@"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "不支持的 ABI $abi" >&2; exit 1 ;;
    esac
    dir="android/build/generated/jniLibs/$abi"
    mkdir -p "$dir"
    out="$dir/libpicotermux.so"
    "$tools/${target}26-clang" -std=c11 -Wall -Wextra -Werror -O2 -fPIE -pie \
        -fstack-protector-strong -D_FORTIFY_SOURCE=2 \
        -Wl,-z,relro,-z,now,-z,max-page-size=16384,--gc-sections,--strip-all \
        android/src/main/cpp/termux_pty.c -o "$out.new-$$"
    mv "$out.new-$$" "$out"
    echo "$out"
done
