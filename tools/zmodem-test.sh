#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../android"
command -v rz >/dev/null
command -v sz >/dev/null
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
bash ../tools/build-core.sh --host
javac --release 17 -encoding UTF-8 -d "$work" src/main/java/io/pico/android/Zmodem.java tests/ZmodemTest.java
java -Djava.library.path="$PWD/build/host" -Dfile.encoding=UTF-8 -classpath "$work" io.pico.android.ZmodemTest "$work"
