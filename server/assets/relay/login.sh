# Executed via sh -c for local and SSH interactive logins. $1 is one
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
    [[ -o interactive ]] || return 0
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
    # ZLE expands PS1 again on SIGWINCH and reset-prompt. Keep both
    # boundaries inside PS1 so those redraws also restore the idle state
    # cleared by OSC 133 A. Never evaluate the user's prompt ourselves.
    typeset -g _pico_start=$'%{\e]133;A;redraw=1\a%}'
    typeset -g _pico_idle=$'%{\e]7501;state=idle:app=zsh\a%}'
    typeset -g _pico_end=$'%{\e]133;B\a%}'$_pico_idle
    typeset -gi _pico_running=0
    _pico_mark_prompt() {
        if [[ $PS1 == *$'\e]133;'* ]]; then
            # Preserve an existing integration, including explicit redraw=0.
            [[ $PS1 == *$'\e]7501;'* ]] || PS1+=$_pico_idle
        else
            PS1="$_pico_start$PS1$_pico_end"
        fi
    }
    _pico_first_line() {
        # A later precmd hook may replace the very first PS1. Subsequent
        # prompts are decorated after the theme, before ZLE expands PS1.
        add-zle-hook-widget -d line-init _pico_first_line
        if [[ $PS1 != *$'\e]133;'* ]]; then
            _pico_mark_prompt
            zle reset-prompt
        fi
    }
    _pico_precmd() {
        local rc=$?
        if (( _pico_running )); then
            builtin printf '\033]133;D;%d\007' "$rc" >/dev/tty
            _pico_running=0
        fi
        _pico_ssh_pwd
        builtin printf '\033]2;%s\007' "${(V)HOST}" >/dev/tty
        if [[ ! -o promptpercent || ! -o zle ]]; then
            builtin printf '\033]7501;state=idle:app=zsh\007' >/dev/tty
            return 0
        fi
        if [[ ${precmd_functions[-1]} != _pico_precmd ]]; then
            precmd_functions=(${precmd_functions:#_pico_precmd} _pico_precmd)
            autoload -Uz add-zle-hook-widget
            add-zle-hook-widget line-init _pico_first_line
        fi
        _pico_mark_prompt
    }
    _pico_ssh_command() {
        if [[ $PS1 == "$_pico_start"*"$_pico_end" ]]; then
            PS1=${PS1#"$_pico_start"}
            PS1=${PS1%"$_pico_end"}
            _pico_running=1
            builtin printf '\033]133;C\007' >/dev/tty
        elif [[ $PS1 == *"$_pico_idle" ]]; then
            PS1=${PS1%"$_pico_idle"}
        fi
        builtin printf '\033]7501;state=clear\007\033]2;%s\007' "${(V)1}" >/dev/tty
    }
    typeset -ga chpwd_functions precmd_functions preexec_functions
    chpwd_functions+=(_pico_ssh_pwd)
    precmd_functions+=(_pico_precmd)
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
