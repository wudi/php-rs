#!/usr/bin/env bash
set -euo pipefail

# Append to the workspace rustflags so macOS keeps its Homebrew PCRE2 path.
cargo_config=(--config 'build.rustflags = ["-Dwarnings"]')

case "${1:-}" in
    lint)
        cargo fmt --all --check
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --locked -- -D warnings
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --all-features --locked -- -D warnings
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --no-default-features --locked -- -D warnings
        ;;
    build)
        shift
        cargo "${cargo_config[@]}" build --release --locked -p php-cli "$@"
        cargo "${cargo_config[@]}" test --release --locked -p php-lexer -p php-parser
        cargo "${cargo_config[@]}" test --release --locked -p php-cli --test server "$@"
        binaries="${CARGO_TARGET_DIR:-target}/release"
        "$binaries/php-rs" -v
        "$binaries/php-fpm" -v
        ;;
    *)
        echo 'Usage: ci.sh lint | ci.sh build [cargo feature options]' >&2
        exit 2
        ;;
esac
