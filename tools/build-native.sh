#!/usr/bin/env bash
# ANDROID_NDK_HOME=/path/to/android-ndk-r28c bash tools/build-native.sh
# Requires native/ghostty/<ABI>/libghostty-vt.a (see native/ghostty/rebuild.sh).
set -euo pipefail
cd "$(dirname "$0")/.."
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}/ndk/28.2.13676358}}
tools="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [[ ! -x "$tools/clang" ]]; then
    echo "请将 ANDROID_NDK_HOME 指向 NDK r28c 的安装目录。" >&2
    exit 1
fi
abis=("$@")
if [[ $# == 0 ]]; then abis=(arm64-v8a x86_64); fi
for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "不支持的 ABI $abi" >&2; exit 1 ;;
    esac
    compiler="$tools/${target}26-clang"
    mkdir -p "build/jni/$abi" "jniLibs/$abi"
    "$compiler" -std=c11 -O2 -fPIC -fvisibility=hidden -Wall -Wextra -Werror \
        -DGHOSTTY_STATIC -I native/ghostty/include -c native/relay.c -o "build/jni/$abi/relay.o"
    "$compiler" -shared -Wl,--no-undefined,-soname,librelay.so,--exclude-libs,ALL \
        -Wl,-z,relro,-z,now,-z,max-page-size=16384 -Wl,--gc-sections \
        "build/jni/$abi/relay.o" "native/ghostty/$abi/libghostty-vt.a" \
        -lm -llog -ldl -ljnigraphics -o "build/jni/$abi/librelay.so"
    "$tools/llvm-strip" --strip-unneeded -o "jniLibs/$abi/librelay.so" "build/jni/$abi/librelay.so"
    echo "jniLibs/$abi/librelay.so"
done
