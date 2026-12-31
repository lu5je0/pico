#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# A local Nix shell also provides the Vulkan loader for GPUI on NixOS.
if [[ -e /etc/NIXOS && -z "${PAWSSH_RUNPATH:-}" ]]; then
    exec nix develop "path:$PWD/dev" -c bash "$PWD/build.sh" "$@"
fi
if [[ $(uname -s) == Darwin ]]; then
    export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-13.0}
    export SDKROOT=${SDKROOT:-$(xcrun --sdk macosx --show-sdk-path)}
    export CC=${CC:-/usr/bin/clang} CXX=${CXX:-/usr/bin/clang++}
    export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=${CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER:-/usr/bin/clang}
    # Build the FreeType sources in freetype-sys into the app. A Homebrew
    # dylib would bind the distributable to the build machine's prefix.
    export FREETYPE2_NO_PKG_CONFIG=1
    bash native/ghostty-macos.sh
fi
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
cargo build --release --locked "$@"
mkdir -p ../dist
install -m755 "${CARGO_TARGET_DIR:-target}/release/pico" ../dist/pico.new-$$
mv -f ../dist/pico.new-$$ ../dist/pico
../dist/pico --version
