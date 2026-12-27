#!/usr/bin/env bash
# Use the local build without modifying the system terminal or SSH settings.
set -euo pipefail
cd "$(dirname "$0")"
test -x ../dist/pico || bash build.sh
data=${XDG_DATA_HOME:-$HOME/.local/share}
bin=$HOME/.local/bin
app=io.pico.desktop
icon=$data/icons/hicolor
entry=$data/applications
mkdir -p "$bin" "$icon/scalable/apps" "$icon/256x256/apps" "$entry"
[[ ! -e "$bin/pico" ]] || grep -Fqx "Exec=\"$bin/pico\"" "$entry/$app.desktop" || {
    echo "已存在其他 pico 程序，请检查 $bin/pico" >&2
    exit 1
}
install -m755 ../dist/pico "$bin/pico.new-$$"
mv -f "$bin/pico.new-$$" "$bin/pico"
install -m644 ../branding/pico.svg "$icon/scalable/apps/$app.svg"
install -m644 ../branding/pico-256.png "$icon/256x256/apps/$app.png"
touch "$icon"
cat > "$entry/$app.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=pico
GenericName=SSH Terminal
GenericName[zh_CN]=SSH 终端
Exec="$bin/pico"
Icon=$app
StartupWMClass=$app
Keywords=shell;ssh;terminal;
Categories=System;TerminalEmulator;
Terminal=false
EOF
printf 'pico 已安装到 %s\n' "$bin/pico"
