#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
# A local Nix shell also provides the Vulkan loader for GPUI on NixOS.
if [[ -e /etc/NIXOS && -z "${PAWSSH_RUNPATH:-}" ]]; then
    exec nix develop "path:$PWD/dev" -c bash "$PWD/build.sh" "$@"
fi
export CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-2}
cargo build --release --locked "$@"
mkdir -p ../dist
install -m755 "${CARGO_TARGET_DIR:-target}/release/pico" ../dist/pico.new-$$
mv -f ../dist/pico.new-$$ ../dist/pico
../dist/pico --version
