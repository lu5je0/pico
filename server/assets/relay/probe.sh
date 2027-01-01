#!/bin/sh
set -eu
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
bin="$HOME/.local/bin/pico-server"
prefix=
if [ ! -e "$bin" ] && [ ! -L "$bin" ]; then
    bin="$HOME/.local/bin/relay-server"
    prefix=OLD_
fi
if [ -x "$bin" ] && [ -f "$bin" ] && [ ! -L "$bin" ]; then
    digest=$(sha256sum < "$bin")
    # Verify the executable separately from the running daemon. A previous
    # daemon may still be hosting sessions after the binary is replaced.
    case "${digest%% *}" in
        __RELAY_SHA256__) ready=RELAY_READY ;;
        251c5274d0f6795c21077aa388dbecc798cd30d75c64c6dfb9085f02fd8aa54c|bc2cc8d29ff63f4901b080d20656fcf7f0bf6f63acd7909b1b9b14603190a588) ready=RELAY_READY ;;
        3fddf8544caa282ca0c8ccfa2934335965ed76a67f4b828208b3c38353e293a1|96847f6578437e8869f5f70111d4a598ce0ee8888fe4c82f13ecad0142f81435) ready=RELAY_READY ;;
        0efcff85b730fb53871a7106c5ab42287885eb8adb8aa8fcb0840b67c4f8ecee|479bf77f8ee402bcc9952533a2124e477c5ea82937d53d07fef37f1abe0fc28d) ready=RELAY_READY ;;
        288d53c927ce8bb50ababf84424b828b01b1468269cf1a4cc7aae1681ca10652|32c74fc953d1c35d9e195516cd8eb6f43726978e50dbc0131427734ddd751b79) ready=RELAY_READY ;;
        7ece4d747812fc15d47411da1be0937806019968e01c13af94fa052aa0ec6d84|1a3eb33db58b04549153f6405ee95cab96d0d39b37ac0534b37bda2badb4b402) ready=RELAY_READY ;;
        08c51c69b82f1397d65591fb9abe7fd4a49f7ed483ea1b76cfb7fe9f09cdb6c8|e199f57da55aa51607e70d85d2f04f6ea3ad420f70d1407209b44fa49b397c50) ready=RELAY_READY ;;
        9f73308d6d483ffd81065bcba662c1407fc0198d1e1774f1a3f3195782a0c1a2|0d9324d1ae71c53ce1d1790519423da632a04c8267f42044dc9b6e4890cb4c23) ready=RELAY_READY ;;
        a44d4a857681d3775c362ea92354a0c67b73fd60acb20a064c97cf10129d01ea|423079b9dd11b091678e5da9c92bfd628a5e8552c14fa48d3f3a357c3f9198c1) ready=RELAY_READY ;;
        073353d04dd73974dc24e24797d922ef028b8ff486f6f604e91a99cb00c8cd72|7c77d24fdba02de709bf3fbbdcb0f50b7bd2462fd457675257251cab30c8694c) ready=RELAY_READY ;;
        2d63d669f4e15b3970cdd0a956aa9cf60aae14a780310170d0292da2f3453d7f|a03006f6d61c05c66ef2ead13549c8333fe301df23e9d374f994eb9e392eeab5) ready=RELAY_READY ;;
        772f687bd1ac830ea56ee5fbaddef3adb4eb9b828f90a0b294733efbc334eac3|a4287c80aefb4ad7518352363644f3135e1d900542762bc0d75d771a320f5e32) ready=RELAY_READY ;;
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
        echo "$prefix$ready"
        exit 0
    fi
fi
echo RELAY_INSTALL
