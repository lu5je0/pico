#!/usr/bin/env bash
# User installation from the unpacked Linux archive. Never change the default terminal.
set -euo pipefail
cd -- "$(dirname -- "$0")"
app=io.pico.desktop
bin=$HOME/.local/bin
data=${XDG_DATA_HOME:-$HOME/.local/share}
menu=$data/applications/$app.desktop
icons=$data/icons/hicolor
[[ $HOME = /* && $data = /* ]] || { echo "HOME 和 XDG_DATA_HOME 必须是绝对路径" >&2; exit 1; }
case "$bin" in
    *[\"\\\`\$%]*|*$'\n'*|*$'\r'*) echo "该路径无法安全写入应用菜单" >&2; exit 1 ;;
esac
# Match the source installer, including its quoted absolute Exec line.
if [[ -e $bin/pico || -L $bin/pico || -e $menu ]]; then
    grep -Fxq "Exec=\"$bin/pico\"" "$menu" || {
        echo "已有其他 pico 程序或菜单项，未覆盖" >&2
        exit 1
    }
fi
mkdir -p "$bin" "$data/applications" "$icons/scalable/apps" "$icons/256x256/apps"
tmp=$(mktemp -d "$bin/.pico.XXXXXXXX")
trap 'rm -rf -- "$tmp"' EXIT
install -m755 bin/pico "$tmp/pico"
"$tmp/pico" --version
while IFS= read -r line; do
    if [[ $line == Exec=pico ]]; then
        printf 'Exec="%s/pico"\n' "$bin"
    else
        printf '%s\n' "$line"
    fi
done <"share/applications/$app.desktop" >"$tmp/menu"
install -m644 "share/icons/hicolor/scalable/apps/$app.svg" "$icons/scalable/apps/$app.svg"
install -m644 "share/icons/hicolor/256x256/apps/$app.png" "$icons/256x256/apps/$app.png"
touch "$icons"
install -m644 "$tmp/menu" "$menu"
mv -f -- "$tmp/pico" "$bin/pico"
printf 'pico 已安装到 %s/pico\n' "$bin"
