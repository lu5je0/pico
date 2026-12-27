#!/usr/bin/env bash
# Same release as the Linux and Android archives. Use only the macOS static slice.
set -euo pipefail
dest="$(cd "$(dirname "$0")/../../third_party/ghostty" && pwd)/macos-universal"
archive=libghostty-vt.a
expected=b73904a976fb070864d218dded72f265585426824c164e7faa71c90c0873e78f
mkdir -p "$dest"
cd "$dest"
if [[ -f "$archive" ]] && echo "$expected  $archive" | shasum -a 256 -c - >/dev/null; then
    exit 0
fi
tmp=$(mktemp -d "$dest/build.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
cd "$tmp"
curl --fail --silent --show-error --location --retry 3 --proto '=https' \
    https://release.files.ghostty.org/libghostty-vt/1.1.0/ghostty-vt-1.1.0.xcframework.zip -o ghostty.zip
echo 'b5f38b438b152a9814ecb17b97b8303e61a56533613034f4486af4395def236a  ghostty.zip' | shasum -a 256 -c -
unzip -p ghostty.zip "ghostty-vt.xcframework/macos-arm64_x86_64/$archive" > "$archive"
echo "$expected  $archive" | shasum -a 256 -c -
mv "$archive" "$dest/$archive"
