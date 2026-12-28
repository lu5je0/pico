#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../android"
command -v trz >/dev/null
command -v tsz >/dev/null
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
json=${JSON_JAR:-$(find "${GRADLE_USER_HOME:-$HOME/.gradle}/caches/modules-2/files-2.1/org.json/json" -name 'json-[0-9]*.jar' -print -quit)}
[[ -r $json ]] || { echo '指定 JSON_JAR 为 JVM 测试用 org.json 的 jar 文件' >&2; exit 1; }
bash ../tools/build-core.sh --host
javac --release 17 -encoding UTF-8 -classpath "$json" -d "$work" src/main/java/io/pico/android/Trzsz.java tests/TrzszTest.java
java -Djava.library.path="$PWD/build/host" -Dfile.encoding=UTF-8 -classpath "$work:$json" io.pico.android.TrzszTest "$work"
