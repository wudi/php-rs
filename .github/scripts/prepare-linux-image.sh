#!/usr/bin/env bash
set -euo pipefail

archives=$1
context=$2
shift 2
mkdir -p "$context"
cp docker/linux-release/runtime-packages.txt "$context/"
for platform in "$@"; do
    archive="php-rs-${platform%:*}.tar.gz"
    directory="$context/${platform#*:}"
    (cd "$archives"; sha256sum --check "$archive.sha256")
    mkdir -p "$directory/bin" "$directory/licenses"
    tar -xzf "$archives/$archive" -C "$directory/licenses"
    mv "$directory/licenses/php-rs" "$directory/licenses/php-fpm" "$directory/bin/"
done
