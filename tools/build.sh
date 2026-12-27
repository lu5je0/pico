#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

sdk=${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}
if [[ -f local.properties ]]; then
  local_sdk=$(sed -n 's/^sdk\.dir=//p' local.properties | tail -n 1)
  if [[ -n "$local_sdk" && -d "$local_sdk" ]]; then
    if [[ -n "${RELAY_NIX_ANDROID_SDK:-}" && ! "$local_sdk" -ef "$RELAY_NIX_ANDROID_SDK" ]]; then
      echo '请移除 local.properties 中覆盖 Nix 环境的 sdk.dir 设置。' >&2
      exit 1
    fi
    sdk=$local_sdk
  fi
fi
config=android/build.gradle.kts
tools_version=$(sed -n 's/.*buildToolsVersion = "\([^"]*\)".*/\1/p' "$config")
tools="$sdk/build-tools/$tools_version"
if [[ ! -x "$tools/aapt2" || ! -x "$tools/apksigner" ]]; then
  echo '找不到 Android Build Tools。请用 nix develop ./tools/android -c bash tools/build.sh 构建。' >&2
  exit 1
fi

# 每个项目只创建一次正式签名。部分文件丢失时停止，避免覆盖已有升级凭据。
if [[ ! -f .signing/relay.jks || ! -f .signing/signing.properties ]]; then
  if [[ -e .signing ]]; then
    echo '签名目录不完整，请从备份恢复 .signing 后再试。' >&2
    exit 1
  fi
  (
    umask 077
    mkdir .signing
    export RELAY_KEY_PASSWORD=$(od -An -N24 -tx1 /dev/urandom | tr -d ' \n')
    "${JAVA_HOME:+$JAVA_HOME/bin/}keytool" -genkeypair -keystore .signing/relay.jks \
      -storepass:env RELAY_KEY_PASSWORD -keypass:env RELAY_KEY_PASSWORD -alias relay \
      -keyalg RSA -keysize 3072 -validity 10000 -dname 'CN=Relay SSH, OU=Personal, O=Relay SSH, C=CN'
    printf 'password=%s\n' "$RELAY_KEY_PASSWORD" > .signing/signing.properties
  )
fi

if [[ $# == 0 ]]; then set -- :android:assembleRelease; fi
args=()
release=false
for arg in "$@"; do
  case "$arg" in
    # Keep the old root task names accepted by existing build commands.
    assembleRelease|:assembleRelease|assemble|build) arg=":android:${arg#:}" ;;
  esac
  case "$arg" in
    :android:assembleRelease|:android:assemble|:android:build) release=true ;;
  esac
  args+=("$arg")
done
./gradlew "-Pandroid.aapt2FromMavenOverride=$tools/aapt2" "${args[@]}"
if [[ "$release" != true ]]; then exit 0; fi
apk=$(find android/build/outputs/apk/release -maxdepth 1 -name '*-release.apk' -print -quit)
[[ -n "$apk" ]] || { echo '找不到签名 APK。' >&2; exit 1; }
"$tools/apksigner" verify --verbose "$apk"
version=$(sed -n 's/.*versionName = "\([^"]*\)".*/\1/p' "$config")
mkdir -p dist
out="dist/RelaySSH-$version.apk"
cp "$apk" "$out"
# Keep the feed filename accepted by installed 0.1.2 and 0.1.3 clients.
cp "$out" "dist/pico-$version.apk"
sha256sum "$out"
python3 tools/release.py --aapt "$tools/aapt"
