#!/usr/bin/env bash
# Internal entry point shared by the two public tools/build-*.sh wrappers.
set -euo pipefail
cd "$(dirname "$0")/.."

library=$1
shift
case "$library" in
  picovt|picoime) ;;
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
    out="build/generated/jniLibs/$abi/lib$library.so"
    mkdir -p "$work" "$(dirname "$out")"
    case "$library" in
        picovt)
            "$compiler" "${cflags[@]}" -DGHOSTTY_STATIC -I "$ghostty/include" \
                -c "$src/relay.c" -o "$work/picovt.o"
            "$compiler" -shared -Wl,--no-undefined,-soname,libpicovt.so,--exclude-libs,ALL \
                "${ldflags[@]}" -Wl,--gc-sections "$work/picovt.o" "$ghostty/$abi/libghostty-vt.a" \
                -lm -llog -ldl -ljnigraphics -o "$work/libpicovt.so"
            "$tools/llvm-strip" --strip-unneeded -o "$out" "$work/libpicovt.so"
            ;;
        picoime)
            "$compiler" "${cflags[@]}" -I native/rime/include -shared "$src/rime_bridge.c" -ldl \
                -Wl,--no-undefined,-soname,libpicoime.so,--strip-all "${ldflags[@]}" -o "$out"
            ;;
    esac
    echo "android/$out"
done
