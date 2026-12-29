# POSIX sh. Print just the PTY type. Only write the new entry, never replace
# an existing user file. This program also runs inside pico-server jump.
pico_terminfo() (
    command -v infocmp >/dev/null || exit 1
    infocmp xterm-pico && exit 0
    command -v tic >/dev/null || exit 1
    case "$HOME" in /*) ;; *) exit 1 ;; esac
    umask 077
    root=$HOME/.terminfo
    [ ! -L "$root" ] && mkdir -p "$root" || exit 1
    tmp=$(mktemp -d "$root/.pico.XXXXXXXX") || exit 1
    trap 'rm -rf "$tmp"' EXIT
    printf "xterm-pico|Pico terminal,\n\tuse=xterm-256color,\n" >"$tmp/entry.src" || exit 1
    tic -x -o "$tmp" "$tmp/entry.src" || exit 1
    # ncurses uses either the first character or its hex code.
    for bucket in x 78; do
        file=$tmp/$bucket/xterm-pico
        [ -f "$file" ] || continue
        dir=$root/$bucket
        [ ! -L "$dir" ] && mkdir -p "$dir" || exit 1
        dest=$dir/xterm-pico
        if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
            ln "$file" "$dest" || :
        fi
        break
    done
    # A concurrent login may have installed the same entry.
    infocmp xterm-pico
)
if pico_terminfo </dev/null >/dev/null 2>&1; then
    echo xterm-pico
else
    echo xterm-256color
fi
