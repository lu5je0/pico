#!/bin/sh
# Android supplies both files in this script over the authenticated SSH channel.
set -eu
umask 077
export LC_ALL=C
fail() { printf 'Relay SSH: %s\n' "$*" >&2; exit 1; }
digest() { sum=$(sha256sum < "$1") || return 1; printf '%s\n' "${sum%% *}"; }
managed() { grep -aFq 'Relay SSH managed file: relay-server v1' "$1"; }
wait_ready() {
    n=0
    while [ "$n" -lt 15 ]; do
        if "$bin" status >/dev/null 2>&1; then return 0; fi
        n=$((n + 1))
        sleep 0.2
    done
    return 1
}
current_ready() {
    "$bin" list --json >/dev/null 2>&1 &&
        "$bin" resize-status >/dev/null 2>&1 &&
        "$bin" modes-status >/dev/null 2>&1 &&
        "$bin" frames-status >/dev/null 2>&1
}
idle() {
    # Preserve the trailing newline with a sentinel. Empty, truncated or
    # unfamiliar output cannot prove that there are no detached sessions.
    sessions=$("$bin" list 2>/dev/null && printf .) || return 1
    [ "$sessions" = "$(printf 'ID\tPID\tSTATE\tROWS\tCOLS\n.')" ]
}
cleanup() {
    if [ -n "$tmp_bin" ]; then rm -f "$tmp_bin"; fi
    if [ -n "$tmp_unit" ]; then rm -f "$tmp_unit"; fi
}

install_relay() {
    [ "$(uname -s)" = Linux ] || fail "Linux is required"
    case "$(uname -m)" in
        x86_64|amd64) machine=3e00 ;;
        aarch64|arm64) machine=b700 ;;
        *) fail "unsupported Linux architecture" ;;
    esac
    case "${HOME:-}" in /*) ;; *) fail "HOME must be an absolute path" ;; esac
    for tool in base64 sha256sum od tr grep mktemp systemctl; do
        command -v "$tool" >/dev/null 2>&1 || fail "$tool is required"
    done
    export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
    systemctl --user show -p Version --value >/dev/null || fail "systemd --user is unavailable in this SSH login"

    name=relay-ssh.service
    bin_dir=$HOME/.local/bin
    case "${XDG_CONFIG_HOME:-}" in
        /*) config_home=$XDG_CONFIG_HOME ;;
        *) unset XDG_CONFIG_HOME; config_home=$HOME/.config ;;
    esac
    unit_dir=${config_home%/}/systemd/user
    bin=$bin_dir/relay-server
    unit=$unit_dir/$name
    mkdir -p "$bin_dir" "$unit_dir"
    exec 9<"$bin_dir"
    locked=no
    if command -v flock >/dev/null 2>&1; then
        flock -w 10 9 || fail "another Relay SSH installation is busy"
        locked=yes
    fi
    for file in "$bin" "$unit"; do
        if [ -L "$file" ] || { [ -e "$file" ] && [ ! -f "$file" ]; }; then
            fail "refusing to replace $file"
        fi
    done
    fragment=$(systemctl --user show -p FragmentPath --value "$name" 2>/dev/null || :)
    if [ -n "$fragment" ] && [ "$fragment" != "$unit" ] && [ ! "$fragment" -ef "$unit" ]; then
        fail "a different $name already exists"
    fi

    tmp_bin=
    tmp_unit=
    trap cleanup EXIT
    trap 'exit 1' HUP INT TERM
    tmp_bin=$(mktemp "$bin_dir/.relay-server.XXXXXXXX")
    tmp_unit=$(mktemp "$unit_dir/.relay-ssh.XXXXXXXX")
    base64 -d >"$tmp_bin" <<'PROGRAM'
__RELAY_PROGRAM_B64__
PROGRAM
    magic=$(od -An -tx1 -N6 "$tmp_bin" | tr -d '[:space:]')
    arch=$(od -An -tx1 -j18 -N2 "$tmp_bin" | tr -d '[:space:]')
    [ "$magic" = 7f454c460201 ] && [ "$arch" = "$machine" ] && managed "$tmp_bin" ||
        fail "invalid Relay Server binary or architecture"
    new_hash=$(digest "$tmp_bin")
    printf '# relay-server-sha256=%s\n' "$new_hash" >"$tmp_unit"
    base64 -d >>"$tmp_unit" <<'UNIT'
__RELAY_UNIT_B64__
UNIT
    grep -Fxq '# Relay SSH managed unit v1' "$tmp_unit" &&
        grep -Fxq 'ExecStart=%h/.local/bin/relay-server serve' "$tmp_unit" ||
        fail "invalid Relay Server unit"
    old_hash=
    if [ -f "$unit" ]; then
        grep -Fxq '# Relay SSH managed unit v1' "$unit" || fail "refusing to replace $unit"
        IFS= read -r first < "$unit"
        old_hash=${first#\# relay-server-sha256=}
        [ "${#old_hash}" -eq 64 ] && [ "$old_hash" != "$first" ] || fail "unrecognized $unit"
    fi
    installed_hash=
    if [ -f "$bin" ]; then
        installed_hash=$(digest "$bin")
        if [ "$installed_hash" != "$new_hash" ]; then
            [ "$installed_hash" = "$old_hash" ] && managed "$bin" || fail "refusing to replace $bin"
        fi
    fi

    # Atomic replacement keeps the running daemon and all its PTYs intact.
    if [ "$installed_hash" != "$new_hash" ] || [ ! -x "$bin" ]; then
        chmod 700 "$tmp_bin"
        mv -f "$tmp_bin" "$bin"
        tmp_bin=
    fi
    if [ ! -f "$unit" ] || [ "$(digest "$unit")" != "$(digest "$tmp_unit")" ]; then
        mv -f "$tmp_unit" "$unit"
        tmp_unit=
        systemctl --user daemon-reload
    elif [ -z "$fragment" ] || [ "$(systemctl --user show -p NeedDaemonReload --value "$name")" = yes ]; then
        systemctl --user daemon-reload
    fi
    fragment=$(systemctl --user show -p FragmentPath --value "$name")
    [ "$fragment" -ef "$unit" ] || fail "systemd --user could not load $unit"
    running=no
    if systemctl --user is-active --quiet "$name"; then running=yes; fi
    if ! systemctl --user is-enabled --quiet "$name"; then
        systemctl --user enable --now "$name"
    elif [ "$running" = no ]; then
        systemctl --user start "$name"
    fi
    if [ "$running" = yes ]; then
        # New attach/jump clients take the same directory lock while opening
        # their PTYs. Only restart a responsive, verifiably idle old daemon.
        if ! "$bin" status >/dev/null 2>&1; then
            echo RELAY_PENDING
            return
        fi
        if current_ready; then
            echo RELAY_READY
            return
        fi
        if [ "$locked" != yes ] || ! idle; then
            echo RELAY_PENDING
            return
        fi
        systemctl --user restart "$name"
    fi
    wait_ready && current_ready || fail "updated Relay Server did not become ready; see journalctl --user -u $name"
    echo RELAY_READY
}
install_relay </dev/null
