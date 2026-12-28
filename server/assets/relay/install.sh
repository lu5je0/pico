#!/bin/sh
# Android supplies both files in this script over the authenticated SSH channel.
set -eu
umask 077
export LC_ALL=C
fail() { printf 'pico: %s\n' "$*" >&2; exit 1; }
digest() { sum=$(sha256sum < "$1") || return 1; printf '%s\n' "${sum%% *}"; }
managed() { grep -aFq 'pico managed file: pico-server v1' "$1"; }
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
    # Capability probes alone cannot distinguish compatible patch releases.
    # When systemd exposes the running executable, compare its inode with
    # the atomically installed binary. The normal lock and idle checks apply.
    main_pid=$(systemctl --user show -p MainPID --value "$name" 2>/dev/null || :)
    case "$main_pid" in
        ""|0|*[!0-9]*) ;;
        *) if [ -e "/proc/$main_pid/exe" ] && ! [ "$bin" -ef "/proc/$main_pid/exe" ]; then
               return 1
           fi ;;
    esac
    "$bin" list --json >/dev/null 2>&1 &&
        "$bin" resize-status >/dev/null 2>&1 &&
        "$bin" modes-status >/dev/null 2>&1 &&
        "$bin" frames-status >/dev/null 2>&1 &&
        "$bin" utf8-status >/dev/null 2>&1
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

    name=pico-server.service
    bin_dir=$HOME/.local/bin
    case "${XDG_CONFIG_HOME:-}" in
        /*) config_home=$XDG_CONFIG_HOME ;;
        *) unset XDG_CONFIG_HOME; config_home=$HOME/.config ;;
    esac
    unit_dir=${config_home%/}/systemd/user
    bin=$bin_dir/pico-server
    unit=$unit_dir/$name
    mkdir -p "$bin_dir" "$unit_dir"
    exec 9<"$bin_dir"
    locked=no
    if command -v flock >/dev/null 2>&1; then
        flock -w 10 9 || fail "another pico installation is busy"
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
    tmp_bin=$(mktemp "$bin_dir/.pico-server.XXXXXXXX")
    tmp_unit=$(mktemp "$unit_dir/.pico-service.XXXXXXXX")
    base64 -d >"$tmp_bin" <<'PROGRAM'
__RELAY_PROGRAM_B64__
PROGRAM
    magic=$(od -An -tx1 -N6 "$tmp_bin" | tr -d '[:space:]')
    arch=$(od -An -tx1 -j18 -N2 "$tmp_bin" | tr -d '[:space:]')
    [ "$magic" = 7f454c460201 ] && [ "$arch" = "$machine" ] && managed "$tmp_bin" ||
        fail "invalid pico-server binary or architecture"
    new_hash=$(digest "$tmp_bin")
    printf '# pico-server-sha256=%s\n' "$new_hash" >"$tmp_unit"
    base64 -d >>"$tmp_unit" <<'UNIT'
__RELAY_UNIT_B64__
UNIT
    grep -Fxq '# pico managed unit v1' "$tmp_unit" &&
        grep -Fxq 'ExecStart=%h/.local/bin/pico-server serve' "$tmp_unit" ||
        fail "invalid pico-server unit"
    old_hash=
    if [ -f "$unit" ]; then
        grep -Fxq '# pico managed unit v1' "$unit" || fail "refusing to replace $unit"
        IFS= read -r first < "$unit"
        old_hash=${first#\# pico-server-sha256=}
        [ "${#old_hash}" -eq 64 ] && [ "$old_hash" != "$first" ] || fail "unrecognized $unit"
    fi
    installed_hash=
    if [ -f "$bin" ]; then
        installed_hash=$(digest "$bin")
        if [ "$installed_hash" != "$new_hash" ]; then
            [ "$installed_hash" = "$old_hash" ] && managed "$bin" || fail "refusing to replace $bin"
        fi
    fi

    # Migrate only a verified installation. Keep the old service and paths
    # intact while any PTY (including a detached session) still belongs to it.
    old_name=relay-ssh.service
    old_unit=$unit_dir/$old_name
    old_bin=$bin_dir/relay-server
    migrate=no
    if [ -f "$old_unit" ] && grep -Fxq '# Relay SSH managed unit v1' "$old_unit"; then
        [ ! -L "$old_unit" ] && [ ! -L "$old_bin" ] && [ -f "$old_bin" ] &&
            grep -Fxq 'ExecStart=%h/.local/bin/relay-server serve' "$old_unit" &&
            grep -aFq 'Relay SSH managed file: relay-server v1' "$old_bin" &&
            grep -Fxq "# relay-server-sha256=$(digest "$old_bin")" "$old_unit" ||
            fail "refusing to migrate unverified files"
        legacy_fragment=$(systemctl --user show -p FragmentPath --value "$old_name")
        [ -z "$legacy_fragment" ] || [ "$legacy_fragment" -ef "$old_unit" ] ||
            fail "a different legacy service is active"
        if systemctl --user is-active --quiet "$old_name"; then
            if [ "$locked" != yes ] || ! (bin=$old_bin; idle); then
                echo RELAY_PENDING
                return
            fi
        fi
        migrate=yes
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
    if [ "$migrate" = yes ]; then
        systemctl --user disable --now "$old_name"
    fi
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
    wait_ready && current_ready || fail "updated pico-server did not become ready; see journalctl --user -u $name"
    if [ "$migrate" = yes ]; then
        rm -f "$old_unit" "$old_bin"
        systemctl --user daemon-reload
    fi
    echo RELAY_READY
}
install_relay </dev/null
