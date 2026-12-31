#!/usr/bin/env bash
# Package an existing native build. No cargo, download, signing account or
# Apple developer certificate is required. Use the host of the input binary.
set -euo pipefail
umask 022
root=$(cd -- "$(dirname -- "$0")/.." && pwd -P)
pack=$root/desktop/packaging
binary=$root/dist/pico
out=$root/dist

usage() {
    printf '%s\n' 'Usage: bash desktop/package.sh [--binary FILE] [--out DIRECTORY]'
    printf '%s\n' 'Defaults: dist/pico and dist/ in this repository.'
}
die() { printf 'pico: %s\n' "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary) [[ $# -ge 2 ]] || die "missing binary path"; binary=$2; shift 2 ;;
        --out) [[ $# -ge 2 ]] || die "missing output directory"; out=$2; shift 2 ;;
        --help|-h) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
done
[[ -f $binary && -x $binary ]] || die "missing binary $binary (run desktop/build.sh first)"
[[ $binary = /* ]] || binary=$PWD/$binary
[[ -n $out ]] || die "empty output directory"
mkdir -p -- "$out"
out=$(cd -- "$out" && pwd -P)
tmp=$(mktemp -d "$out/.pico-package.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
# Use a private copy throughout, including for version and architecture checks.
install -m755 "$binary" "$tmp/pico"
version=$("$tmp/pico" --version)
[[ $version =~ ^pico[[:space:]]([0-9]+\.[0-9]+\.[0-9]+)$ ]] || die "unexpected pico version"
version=${BASH_REMATCH[1]}

licenses() {
    mkdir -p "$1"
    install -m644 "$root/LICENSE" "$1/LICENSE"
    install -m644 "$root/shared/assets/licenses/font.txt" "$1/font.txt"
    install -m644 "$root/shared/assets/licenses/freetype.txt" "$1/freetype.txt"
    install -m644 "$root/third_party/gpui/LICENSE-APACHE" "$1/gpui.txt"
    install -m644 "$root/third_party/gpui/Apache-2.0.txt" "$1/Apache-2.0.txt"
    install -m644 "$root/shared/assets/licenses/libghostty-vt.txt" "$1/libghostty-vt.txt"
    install -m644 "$root/third_party/ghostty/NOTICES.txt" "$1/ghostty-notices.txt"
}

package_linux() {
    local name=pico-linux-x86_64 id=io.pico.desktop
    local bundle=$tmp/$name
    archive=$name.tar.gz
    [[ $(file -b "$tmp/pico") == ELF\ 64-bit*x86-64* ]] || die "expected a Linux x86_64 binary"
    mkdir -p "$bundle/bin" "$bundle/share/applications" "$bundle/share/icons/hicolor/"{scalable,256x256}/apps
    install -m755 "$tmp/pico" "$bundle/bin/pico"
    install -m644 "$pack/$id.desktop" "$bundle/share/applications/$id.desktop"
    install -m644 "$root/branding/pico.svg" "$bundle/share/icons/hicolor/scalable/apps/$id.svg"
    install -m644 "$root/branding/pico-256.png" "$bundle/share/icons/hicolor/256x256/apps/$id.png"
    install -m755 "$pack/install.sh" "$bundle/install.sh"
    install -m644 "$pack/linux-readme.txt" "$bundle/README.txt"
    licenses "$bundle/share/licenses/pico"
    # Keep timestamps and local build-account information out of the archive.
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -C "$tmp" -cf - "$name" \
        | gzip -n > "$tmp/$archive"
    (cd "$tmp" && sha256sum "$archive" > "$archive.sha256")
}

package_macos() {
    local app=$tmp/pico.app icons=$tmp/pico.iconset minimum edge
    local contents=$app/Contents
    archive=pico-macos-aarch64.zip
    [[ $(lipo -archs "$tmp/pico") == arm64 ]] || die "expected a native Apple Silicon binary"
    # Reject accidental local dylibs. Fonts, server executables, GPUI shaders
    # and libghostty are already embedded in the release executable.
    otool -L "$tmp/pico" | awk '
        NR > 1 && $1 !~ /^\/(System\/Library|usr\/lib)\// {
            print "Unexpected macOS dependency " $1 > "/dev/stderr"; bad=1
        }
        END { exit bad ? 1 : 0 }'
    minimum=$(otool -l "$tmp/pico" | awk '$1 == "minos" { v=$2 } END {print v}')
    [[ $minimum =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]] || die "missing macOS minimum version"
    mkdir -p "$contents/MacOS" "$contents/Resources" "$icons"
    install -m755 "$tmp/pico" "$contents/MacOS/pico"
    sed -e "s/@VERSION@/$version/g" -e "s/@MINIMUM@/$minimum/g" \
        "$pack/Info.plist" > "$contents/Info.plist"
    plutil -lint "$contents/Info.plist"
    for edge in 16 32 128 256 512; do
        sips -z "$edge" "$edge" "$pack/pico-1024.png" \
            --out "$icons/icon_${edge}x${edge}.png" >/dev/null
        sips -z "$((edge*2))" "$((edge*2))" "$pack/pico-1024.png" \
            --out "$icons/icon_${edge}x${edge}@2x.png" >/dev/null
    done
    iconutil -c icns "$icons" -o "$contents/Resources/pico-cat.icns"
    licenses "$contents/Resources/Licenses"
    codesign --force --sign - --timestamp=none "$app"
    ditto -c -k --keepParent "$app" "$tmp/$archive"
    ditto -x -k "$tmp/$archive" "$tmp/verify"
    codesign --verify --deep --strict --verbose=2 "$tmp/verify/pico.app"
    "$tmp/verify/pico.app/Contents/MacOS/pico" --version
    (cd "$tmp" && shasum -a 256 "$archive" > "$archive.sha256")
}

case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) package_linux ;;
    Darwin-arm64) package_macos ;;
    *) die "package on an x86_64 Linux or Apple Silicon macOS host" ;;
esac
mv -f "$tmp/$archive" "$tmp/$archive.sha256" "$out/"
printf 'pico %s\n%s\n%s\n' "$version" "$out/$archive" "$out/$archive.sha256"
