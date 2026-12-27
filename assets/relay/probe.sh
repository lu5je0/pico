#!/bin/sh
set -eu
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
bin="$HOME/.local/bin/relay-server"
if [ -x "$bin" ] && [ -f "$bin" ] && [ ! -L "$bin" ]; then
    digest=$(sha256sum < "$bin")
    if [ "${digest%% *}" = "__RELAY_SHA256__" ] && "$bin" status >/dev/null 2>&1; then
        echo RELAY_READY
        exit 0
    fi
fi
echo RELAY_INSTALL
