#!/usr/bin/env bash
set -euo pipefail

module=${1:?Usage: package-wasi.sh /path/to/php-rs-wasi.wasm}
shim=tests/wasi/node_modules/@bjorn3/browser_wasi_shim
staging=$(mktemp -d)
trap 'rm -rf "$staging"' EXIT

cp "$module" "$staging/php-rs-wasi.wasm"
bash .github/scripts/package-release.sh wasm32-wasip1 "$staging" php-rs-wasi.wasm

cp crates/php-wasi/browser/{index.html,php-rs.mjs,worker.mjs} "$staging/"
cp -R "$shim/dist" "$staging/wasi-shim"
cp "$shim"/LICENSE-{APACHE,MIT} "$staging/wasi-shim/"
bash .github/scripts/package-release.sh wasm32-wasip1-browser "$staging" \
    php-rs-wasi.wasm index.html php-rs.mjs worker.mjs wasi-shim
