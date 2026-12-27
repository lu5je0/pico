#!/usr/bin/env bash
# SHA-256 values from Maven Central beside the indicated artifacts.
# https://repo.maven.apache.org/maven2/com/github/mwiede/jsch/2.28.10/
# https://repo.maven.apache.org/maven2/org/bouncycastle/bcprov-jdk18on/1.87/
set -euo pipefail
cd "$(dirname "$0")/../android/libs"
sha256sum --check <<'SUMS'
df69bf8c042e9335fdd11542eab6f27413105f4b9789c56f0ffaf5c72a2abc38  jsch-2.28.10.jar
12d2d3dd82a9ec15e92ec7c7943ee64f6097c6dc12c07e984f1693b77565b9aa  bcprov-jdk18on-1.87.jar
SUMS
for license in licenses/*; do
    cmp "$license" "../src/main/assets/$license"
done
