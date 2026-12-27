#!/usr/bin/env bash
# Android NDK r28c on x86-64 Linux. Only the JNI shim is compiled here.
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
    mkdir -p "jniLibs/$abi"
    "$tools/${target}26-clang" -std=c11 -O2 -fPIC -fvisibility=hidden -Wall -Wextra -Werror \
        -I native/rime/include -shared native/rime_bridge.c -ldl \
        -Wl,--no-undefined,-soname,librelayime.so,--strip-all \
        -Wl,-z,relro,-z,now,-z,max-page-size=16384 -o "jniLibs/$abi/librelayime.so"
    echo "jniLibs/$abi/librelayime.so"
done
