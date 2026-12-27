#!/bin/sh
set -eu
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
bin="$HOME/.local/bin/relay-server"
if [ -x "$bin" ] && [ -f "$bin" ] && [ ! -L "$bin" ]; then
    digest=$(sha256sum < "$bin")
    # Recognized older programs are only queried with status. 1.2.0 supports
    # jump and resume; 1.1.0 can only serve direct tabs.
    case "${digest%% *}" in
        __RELAY_SHA256__) ready=RELAY_READY ;;
        c4d2c2af5c9836498d1057bfac51952ef3bfdfc3e18832705d67dead5aeeb805|91fd65f75d42a31beef5f9e732d917441f81ff149e57e5dabf9ee5197f7d27d1) ready=RELAY_LEGACY ;;
        9692e739dfb4760495fbc508afa341a75ed5ddf1f8ae6bfa2ee07b9b01165b6d|bf584340d11ad2a9513fbe83678b749c95ad3753fe0801294b02d96872cf5fd2) ready=RELAY_DIRECT ;;
        *) ready= ;;
    esac
    if [ -n "$ready" ] && "$bin" status >/dev/null 2>&1; then
        # A replacement executable on disk may still talk to the old daemon.
        if [ "$ready" = RELAY_READY ] && ! "$bin" color-status >/dev/null 2>&1; then
            ready=RELAY_LEGACY
        fi
        echo "$ready"
        exit 0
    fi
fi
echo RELAY_INSTALL
