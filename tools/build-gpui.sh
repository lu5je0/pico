#!/usr/bin/env bash
# Build the embedded GPUI scene library for the ABIs packaged by Android.
set -euo pipefail
cd "$(dirname "$0")/.."
ndk=${ANDROID_NDK_HOME:-${ANDROID_NDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}/ndk/28.2.13676358}}
bin="$ndk/toolchains/llvm/prebuilt/linux-x86_64/bin"
test -x "$bin/clang" || { echo '请设置 ANDROID_NDK_HOME，使用 NDK r28c' >&2; exit 1; }
export CARGO_TARGET_DIR="$PWD/android/gpui/target"
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$PWD=/pico -C link-arg=-Wl,-z,max-page-size=16384"
if [[ $# == 0 ]]; then set -- arm64-v8a x86_64; fi
for abi in "$@"; do
    case "$abi" in
        arm64-v8a) target=aarch64-linux-android ;;
        x86_64) target=x86_64-linux-android ;;
        *) echo "不支持的 ABI $abi" >&2; exit 1 ;;
    esac
    suffix=${target//-/_}
    export "CARGO_TARGET_${suffix^^}_LINKER=$bin/${target}26-clang"
    export "CC_$suffix=$bin/${target}26-clang" "CXX_$suffix=$bin/${target}26-clang++" "AR_$suffix=$bin/llvm-ar"
    cargo build --manifest-path android/gpui/Cargo.toml --release --locked --target "$target" -j "${CARGO_BUILD_JOBS:-2}"
    dest="android/build/generated/jniLibs/$abi/libpico_gpui.so"
    install -D -m755 "$CARGO_TARGET_DIR/$target/release/libpico_gpui.so" "$dest"
done
