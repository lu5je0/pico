#!/usr/bin/env bash
set -euo pipefail
exec bash "$(dirname "$0")/../android/native/build-jni.sh" relayime "$@"
