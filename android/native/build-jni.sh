#!/usr/bin/env bash
# Internal entry point shared by the two public tools/build-*.sh wrappers.
set -euo pipefail
cd "$(dirname "$0")/.."

library=$1
shift
case "$library" in
  relay|relayime) ;;
  *) echo "未知的 JNI 库 $library" >&2; exit 1 ;;
esac

ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}/ndk/28.2.13676358}}
tools="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
if [[ ! -x "$tools/clang" ]]; then
    echo "请将 ANDROID_NDK_HOME 指向 NDK r28c 的安装目录。" >&2
    exit 1
fi
if [[ $# == 0 ]]; then set -- arm64-v8a x86_64; fi

src=src/main/cpp
ghostty=../third_party/ghostty
cflags=(-std=c11 -O2 -fPIC -fvisibility=hidden -Wall -Wextra -Werror)
ldflags=(-Wl,-z,relro,-z,now,-z,max-page-size=16384)
for abi in "$@"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "不支持的 ABI $abi" >&2; exit 1 ;;
    esac
    compiler="$tools/${target}26-clang"
    work="build/jni/$abi"
    out="src/main/jniLibs/$abi/lib$library.so"
    mkdir -p "$work" "$(dirname "$out")"
    case "$library" in
        relay)
            "$compiler" "${cflags[@]}" -DGHOSTTY_STATIC -I "$ghostty/include" \
                -c "$src/relay.c" -o "$work/relay.o"
            "$compiler" -shared -Wl,--no-undefined,-soname,librelay.so,--exclude-libs,ALL \
                "${ldflags[@]}" -Wl,--gc-sections "$work/relay.o" "$ghostty/$abi/libghostty-vt.a" \
                -lm -llog -ldl -ljnigraphics -o "$work/librelay.so"
            "$tools/llvm-strip" --strip-unneeded -o "$out" "$work/librelay.so"
            ;;
        relayime)
            "$compiler" "${cflags[@]}" -I native/rime/include -shared "$src/rime_bridge.c" -ldl \
                -Wl,--no-undefined,-soname,librelayime.so,--strip-all "${ldflags[@]}" -o "$out"
            ;;
    esac
    echo "android/$out"
done
