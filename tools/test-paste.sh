#!/usr/bin/env bash
# Linux: build the shared core with tools/build-core.sh --host first.
set -euo pipefail
cd "$(dirname "$0")/../android"
out=$(mktemp -d)
trap 'rm -rf -- "$out"' EXIT
src=src/main/java/io/pico/android
sftp=${SFTP_SERVER:-$(dirname "$(readlink -f "$(command -v ssh)")")/../libexec/sftp-server}
test -x "$sftp" || { echo "Set SFTP_SERVER to the OpenSSH sftp-server executable" >&2; exit 1; }
cc -Wall -Wextra -Werror src/main/cpp/termux_pty.c -o "$out/termux" -lutil
javac --release 17 -d "$out" "$src/PasteStream.java" "$src/TermuxSession.java" tests/PasteStreamTest.java
timeout 25 java -Djava.library.path=build/host -cp "$out" io.pico.android.PasteStreamTest "$sftp" "$out/termux"
