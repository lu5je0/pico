#!/usr/bin/env bash
# Use the local build without modifying the system terminal or SSH settings.
set -euo pipefail
cd "$(dirname "$0")"
test -x ../dist/pawssh || bash build.sh
data=${XDG_DATA_HOME:-$HOME/.local/share}
bin=$HOME/.local/bin
app=io.pawssh.Desktop
icon=$data/icons/hicolor/scalable/apps
entry=$data/applications
mkdir -p "$bin" "$icon" "$entry"
[[ ! -e "$bin/pawssh" ]] || grep -Fqx "Exec=\"$bin/pawssh\"" "$entry/$app.desktop" || {
    echo "已存在其他 pawssh 程序，请检查 $bin/pawssh" >&2
    exit 1
}
install -m755 ../dist/pawssh "$bin/pawssh.new-$$"
mv -f "$bin/pawssh.new-$$" "$bin/pawssh"
install -m644 ../branding/pawssh.svg "$icon/$app.svg"
cat > "$entry/$app.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=PawSSH
GenericName=SSH Terminal
GenericName[zh_CN]=SSH 终端
Exec="$bin/pawssh"
Icon=$app
StartupWMClass=$app
Keywords=shell;ssh;terminal;
Categories=System;TerminalEmulator;
Terminal=false
EOF
printf 'PawSSH 已安装到 %s\n' "$bin/pawssh"
