#!/usr/bin/env bash
set -euo pipefail
: "${ZIG:=zig}"
export ZIG_GLOBAL_CACHE_DIR="${ZIG_GLOBAL_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/relay-ssh/zig}"
export ZIG_LOCAL_CACHE_DIR="${ZIG_LOCAL_CACHE_DIR:-$ZIG_GLOBAL_CACHE_DIR/server}"
root="$(cd "$(dirname "$0")/.." && pwd)"
assets="$root/server/assets/relay"
check=false
if [[ $# == 0 ]]; then
    out="$assets"
elif [[ $# == 1 && $1 == --check ]]; then
    check=true
    out="$(mktemp -d)"
    trap 'rm -rf -- "$out"' EXIT
elif [[ $# == 2 && $1 == --output && -n $2 ]]; then
    out="$(realpath -m -- "$2")"
else
    echo "Usage: $0 [--check | --output DIR]" >&2
    exit 2
fi
cd "$root"
mkdir -p "$out" "$ZIG_LOCAL_CACHE_DIR"
for arch in x86_64 aarch64; do
    binary="$out/relay-server-$arch"
    vt="third_party/ghostty/linux-$arch/libghostty-vt.a"
    if [[ ! -f $vt ]]; then
        echo "缺少 $vt，请先运行 bash third_party/ghostty/rebuild.sh --linux-only" >&2
        exit 1
    fi
    "$ZIG" cc -target "$arch-linux-musl" -static -std=c11 -Oz -s -Wall -Wextra -Werror \
        -fstack-protector-strong -D_FORTIFY_SOURCE=2 -Wl,-z,noexecstack \
        -DGHOSTTY_STATIC -I third_party/ghostty/include server/src/relay-server.c "$vt" -lc -o "$binary"
    file "$binary"
    if readelf -ld "$binary" | grep -Eq 'NEEDED|INTERP'; then
        echo "服务端不能依赖动态加载器" >&2
        exit 1
    fi
    LC_ALL=C grep -aFq 'Relay SSH managed file: relay-server v1' "$binary"
    sha256sum "$binary"
    if "$check"; then
        cmp "$assets/relay-server-$arch" "$binary"
    fi
done
