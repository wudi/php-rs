#!/usr/bin/env bash
# Run the native regression suite, including optimized stack-depth cases.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test --locked --release -p php-engine --lib "$@" -- compat::
cargo test --locked --release -p php-cli --test compat --test workers "$@" -- --test-threads=1
