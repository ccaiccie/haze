#!/usr/bin/env bash
set -euo pipefail

ref=${1:?ref}
arch=${2:?arch}
target=${3:?target}

safe_ref=${ref//\//-}
name=haze-${safe_ref}-linux-${arch}

mkdir "$name"
cp "target/${target}/release/haze" LICENSE README.md packaging/linux/haze.service "$name/"
tar czf "$name.tar.gz" "$name"
sha256sum "$name.tar.gz" > "$name.tar.gz.sha256"
