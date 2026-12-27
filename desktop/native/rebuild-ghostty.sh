#!/usr/bin/env bash
set -euo pipefail
exec bash "$(dirname "$0")/../../third_party/ghostty/rebuild-desktop.sh" "$@"
