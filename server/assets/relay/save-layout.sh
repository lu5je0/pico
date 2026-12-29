set -eu
umask 077
d="${XDG_STATE_HOME:-$HOME/.local/state}/pico"
mkdir -p "$d"
exec 9>"$d/layouts.lock"
flock -w 2 9
f="$d/layouts-v1"
touch "$f"
t=$(mktemp "$d/.layout.XXXXXX")
trap 'rm -f "$t"' EXIT
awk '!seen["s" $1]++ && ++n<=128 {print}' - "$f" > "$t"
mv -f "$t" "$f"
