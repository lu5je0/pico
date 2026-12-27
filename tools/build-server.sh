#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
: "${ZIG:=zig}"
export ZIG_GLOBAL_CACHE_DIR="${ZIG_GLOBAL_CACHE_DIR:-${XDG_CACHE_HOME:-$HOME/.cache}/relay-ssh/zig}"
export ZIG_LOCAL_CACHE_DIR="${ZIG_LOCAL_CACHE_DIR:-$ZIG_GLOBAL_CACHE_DIR/server}"
mkdir -p assets/relay "$ZIG_LOCAL_CACHE_DIR"
for arch in x86_64 aarch64; do
    binary="assets/relay/relay-server-$arch"
    vt="native/ghostty/linux-$arch/libghostty-vt.a"
    if [[ ! -f $vt ]]; then
        echo "缺少 $vt，请先运行 bash native/ghostty/rebuild.sh --linux-only" >&2
        exit 1
    fi
    "$ZIG" cc -target "$arch-linux-musl" -static -std=c11 -Oz -s -Wall -Wextra -Werror \
        -fstack-protector-strong -D_FORTIFY_SOURCE=2 -Wl,-z,noexecstack \
        -DGHOSTTY_STATIC -I native/ghostty/include server/relay-server.c "$vt" -lc -o "$binary"
    file "$binary"
    if readelf -ld "$binary" | grep -Eq 'NEEDED|INTERP'; then
        echo "服务端不能依赖动态加载器" >&2
        exit 1
    fi
    LC_ALL=C grep -aFq 'Relay SSH managed file: relay-server v1' "$binary"
    sha256sum "$binary"
done
