#!/bin/sh
set -eu
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
bin="$HOME/.local/bin/relay-server"
if [ -x "$bin" ] && [ -f "$bin" ] && [ ! -L "$bin" ]; then
    digest=$(sha256sum < "$bin")
    # 1.1.0 from PawSSH 0.1.4 can still serve existing direct tabs. It cannot
    # launch an inner SSH client. Never execute an unrecognized binary.
    case "${digest%% *}" in
        __RELAY_SHA256__) ready=RELAY_READY ;;
        9692e739dfb4760495fbc508afa341a75ed5ddf1f8ae6bfa2ee07b9b01165b6d|bf584340d11ad2a9513fbe83678b749c95ad3753fe0801294b02d96872cf5fd2) ready=RELAY_DIRECT ;;
        *) ready= ;;
    esac
    if [ -n "$ready" ] && "$bin" status >/dev/null 2>&1; then
        echo "$ready"
        exit 0
    fi
fi
echo RELAY_INSTALL
