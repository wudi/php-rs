#!/usr/bin/env bash
set -euo pipefail

target=$1
binary_dir=$2
shift 2

archive="php-rs-$target.tar.gz"
export COPYFILE_DISABLE=1
mkdir -p dist
tar -czf "dist/$archive" -C "$binary_dir" "$@" \
    -C "$PWD" LICENSE LICENSE-PHP-BSD LICENSE-PHP LICENSE-ZEND THIRD-PARTY.md \
    crates/php-engine/third_party/timelib/LICENSE.rst \
    crates/php-engine/third_party/lexbor/LICENSE crates/php-engine/third_party/lexbor/NOTICE \
    crates/php-engine/third_party/fileinfo/LICENSE \
    crates/php-engine/third_party/ferroni/LICENSE \
    crates/php-engine/third_party/brotli/LICENSE crates/php-engine/third_party/brotli/LICENSE.BSD-3-Clause \
    crates/php-engine/third_party/liblzf/LICENSE \
    crates/php-engine/third_party/imagick/LICENSE \
    crates/php-cli/src/composer/runtime/LICENSE crates/php-cli/src/composer/runtime/spdx/LICENSE
cd dist
shasum -a 256 "$archive" > "$archive.sha256"
