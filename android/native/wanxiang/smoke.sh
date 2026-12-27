#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
prefix="${RIMEDIR:-$(dirname "$(dirname "$(command -v rime_deployer)")")}"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
unzip -q ../../src/main/assets/rime/wanxiang.zip -d "$work/shared"
mkdir "$work/user"
cc -std=c11 -Wall -Wextra -I"$prefix/include" -L"$prefix/lib" -Wl,-rpath,"$prefix/lib" \
  smoke.c -lrime -o "$work/smoke"
"$work/smoke" "$work/shared" "$work/user"
