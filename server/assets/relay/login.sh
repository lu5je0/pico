# Executed via sh -c on an authenticated, interactive channel. $1 is one
# quoted argument, never shell code. Fail visibly if the directory vanished.
if [ -n "$1" ]; then
    CDPATH= cd "$1" || exit 1
fi
export TERM_PROGRAM=pico COLORTERM=truecolor
case "$SHELL" in
    */zsh|*/bash) ;;
    *) exec "$SHELL" -l ;;
esac

# A private one-shot startup file. Remove it before loading user code.
umask_before=$(umask)
umask 077
dir=$(mktemp -d /tmp/pico-shell.XXXXXXXX) || exit 1
rc=$dir/.pico-rc
cat >"$rc" <<'PICO_RC' || exit 1
command rm -f -- "$PICO_RC_DIR/.pico-rc" "$PICO_RC_DIR/.zshenv"
command rmdir -- "$PICO_RC_DIR"
unset PICO_RC_DIR
if [ -n "$ZSH_VERSION" ]; then
    if [ -n "$PICO_HAS_ZDOTDIR" ]; then
        export ZDOTDIR="$PICO_OLD_ZDOTDIR"
    else
        unset ZDOTDIR
    fi
    unset PICO_HAS_ZDOTDIR PICO_OLD_ZDOTDIR
    if [ -r "${ZDOTDIR-$HOME}/.zshenv" ]; then . "${ZDOTDIR-$HOME}/.zshenv"; fi
else
    if [ -r "$HOME/.bashrc" ]; then . "$HOME/.bashrc"; fi
fi

# Encode UTF-8 bytes, including literal %, ?, #, spaces and control bytes.
# Both shells provide printf -v. No process is spawned per prompt.
_pico_ssh_pwd() {
    local LC_ALL=C s="$PWD" c hex encoded=
    while [[ -n "$s" ]]; do
        c=${s:0:1}
        s=${s:1}
        case "$c" in
            [a-zA-Z0-9/_.~-]) encoded+="$c" ;;
            *) builtin printf -v hex '%%%02X' "'$c"; encoded+="$hex" ;;
        esac
    done
    builtin printf '\033]7;file://localhost%s\007' "$encoded" >/dev/tty
}
if [ -n "$ZSH_VERSION" ]; then
    _pico_ssh_prompt() {
        _pico_ssh_pwd
        builtin printf '\033]7501;state=idle:app=zsh\007' >/dev/tty
        builtin printf '\033]2;%s\007' "${(V)HOST}" >/dev/tty
    }
    _pico_ssh_command() {
        local -a words
        words=( ${(z)1} )
        while [[ $words[1] == (command|exec|env|[a-zA-Z_]*=*) ]]; do shift words; done
        if [[ ${words[1]:t} == codex ]]; then
          builtin printf '\033]7501;state=idle:app=codex\007' >/dev/tty
        else
          builtin printf '\033]7501;state=clear\007' >/dev/tty
        fi
        builtin printf '\033]2;%s\007' "${(V)1}" >/dev/tty
    }
    typeset -ga chpwd_functions precmd_functions preexec_functions
    chpwd_functions+=(_pico_ssh_pwd)
    precmd_functions+=(_pico_ssh_prompt)
    preexec_functions+=(_pico_ssh_command)
else
    if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
        PROMPT_COMMAND+=(_pico_ssh_pwd)
    else
        PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND; }_pico_ssh_pwd"
    fi
fi
_pico_ssh_pwd
PICO_RC
umask "$umask_before"
export PICO_RC_DIR="$dir"
case "$SHELL" in
    */zsh)
        mv "$rc" "$dir/.zshenv" || exit 1
        export PICO_HAS_ZDOTDIR="${ZDOTDIR+x}" PICO_OLD_ZDOTDIR="${ZDOTDIR-}" ZDOTDIR="$dir"
        exec "$SHELL" -l ;;
    */bash) exec "$SHELL" --rcfile "$rc" -i ;;
esac
