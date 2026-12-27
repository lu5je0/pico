#!/bin/sh
set -eu
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
bin="$HOME/.local/bin/relay-server"
if [ -x "$bin" ] && [ -f "$bin" ] && [ ! -L "$bin" ]; then
    digest=$(sha256sum < "$bin")
    # Verify the executable separately from the running daemon. A previous
    # daemon may still be hosting sessions after the binary is replaced.
    case "${digest%% *}" in
        __RELAY_SHA256__) ready=RELAY_READY ;;
        de4e8b92cb38ed313c4f08cdbf4fc9f81bf5b72144ef4a6941de74636d848ad0|a02d0fe9d680a142fc38fb7920231b84682e190686ee3f914f49a18f82ff524b) ready=RELAY_READY ;;
        e0b225a97d32ebd27ece5a8d949f112106e8338a8a78d35c6db9b6218a2c6cc0|8d08131f4400be0f30841d0c837681b9c8e163301faf3dc0c3c482fd01513710) ready=RELAY_READY ;;
        9b71a88fd0465fd6619938ba697d91b02c6d29445197a28e15332e7141a0378b|709e1e903ce384bd788b71a94141840c9ea717700d07885ca539f49e5ca0dcda) ready=RELAY_SHARED ;;
        9f021ddce0afe51c24350e16e4ffef4aa32f58d495b057e9aeacd5ffcce5c93b|dcce417936acdad0e84548d82084771f462e48e83209da5f0f1bd190f30c74be) ready=RELAY_LEGACY ;;
        c4d2c2af5c9836498d1057bfac51952ef3bfdfc3e18832705d67dead5aeeb805|91fd65f75d42a31beef5f9e732d917441f81ff149e57e5dabf9ee5197f7d27d1) ready=RELAY_LEGACY ;;
        9692e739dfb4760495fbc508afa341a75ed5ddf1f8ae6bfa2ee07b9b01165b6d|bf584340d11ad2a9513fbe83678b749c95ad3753fe0801294b02d96872cf5fd2) ready=RELAY_DIRECT ;;
        *) ready= ;;
    esac
    if [ -n "$ready" ] && "$bin" status >/dev/null 2>&1; then
        # A replacement executable on disk may still talk to the old daemon.
        if [ "$ready" = RELAY_READY ] || [ "$ready" = RELAY_SHARED ]; then
            if ! "$bin" list --json >/dev/null 2>&1; then
                ready=RELAY_LEGACY
            elif [ "$ready" = RELAY_READY ] && ! "$bin" resize-status >/dev/null 2>&1; then
                ready=RELAY_SHARED
            fi
        fi
        echo "$ready"
        exit 0
    fi
fi
echo RELAY_INSTALL
