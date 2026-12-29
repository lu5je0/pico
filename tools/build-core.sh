#!/usr/bin/env bash
# Rust owns the wire protocols; only the C adapter needs target JNI headers.
set -euo pipefail
cd "$(dirname "$0")/.."
src=android/src/main/cpp
core=shared/pico-core
export CARGO_TARGET_DIR="$PWD/$core/target"
# Keep local source paths out of the generated Android libraries.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$PWD=/pico"
flags=(-std=c11 -Wall -Wextra -Werror -O2 -fPIC -fvisibility=hidden -shared -Wl,--exclude-libs,ALL)
build() {
    cargo build --manifest-path "$core/Cargo.toml" --locked --release --features ffi -j "${CARGO_BUILD_JOBS:-2}" "$@"
}

if [[ "${1:-}" == --host ]]; then
    jdk=${JAVA_HOME:-$(dirname "$(dirname "$(readlink -f "$(command -v javac)")")")}
    [[ -r $jdk/include/jni.h ]] || { echo '请指定 JDK 的 JAVA_HOME' >&2; exit 1; }
    out=android/build/host
    mkdir -p "$out"
    build
    "${CC:-cc}" "${flags[@]}" -I "$jdk/include" -I "$jdk/include/linux" -Wl,--no-undefined \
        "$src/pico_core.c" "$CARGO_TARGET_DIR/release/libpico_core.a" -ldl -lpthread -lm \
        -o "$out/libpicocore.so.new-$$"
    mv "$out/libpicocore.so.new-$$" "$out/libpicocore.so"
    exit 0
fi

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
    build --target "$target"
    out="android/build/generated/jniLibs/$abi"
    mkdir -p "$out"
    "$tools/${target}26-clang" "${flags[@]}" \
        -Wl,--no-undefined,-soname,libpicocore.so,-z,relro,-z,now,-z,max-page-size=16384,--gc-sections,--strip-all \
        "$src/pico_core.c" "$CARGO_TARGET_DIR/$target/release/libpico_core.a" \
        -llog -ldl -lm -o "$out/libpicocore.so.new-$$"
    mv "$out/libpicocore.so.new-$$" "$out/libpicocore.so"
    echo "$out/libpicocore.so"
done
