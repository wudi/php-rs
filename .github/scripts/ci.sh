#!/usr/bin/env bash
set -euo pipefail

# Append to the workspace rustflags so macOS keeps its Homebrew PCRE2 path.
cargo_config=(--config 'build.rustflags = ["-Dwarnings"]')

case "${1:-}" in
    lint)
        # Keep normal test builds independent of an installed PHP and old scripts.
        if find tests/cases crates/*/tests -type f \
            \( -name '*.php' -o -name '*.phpt' -o -name '*.inc' \) -print | grep .; then
            echo "Keep PHP regression inputs inline in Rust tests." >&2
            exit 1
        fi
        if grep -REn --include='*.rs' --exclude-dir=composer \
            'include_(str|bytes)!\([^)]*\.(php|phpt|inc)"|Command::new\("php"\)|REF_PHP' \
            crates/*/tests crates/*/src; then
            echo "Rust tests must run without PHP scripts or a reference CLI." >&2
            exit 1
        fi
        # Stripped binaries can hide bundled C code. zstd-sys also exposes
        # the API layer used by the Rust implementation.
        # A local package's display name also contains its source path.
        # Delimit features independently of that path and the dedup marker.
        cargo tree --locked -p php-engine --all-features --prefix none --format '{p}|{f}|' |
            awk -F '[|]' '$1 ~ /^(onig_sys|libzip-sys|zip-sys|lz4-sys|brotli-sys|brotli2) / ||
                 ($1 ~ /^brotli(-decompressor)? / && $2 ~ /(^|,)ffi-api(,|$)/) ||
                 ($1 ~ /^ferroni / && $2 ~ /(^|,)(ffi|onigmo)(,|$)/) ||
                 ($1 ~ /^zstd-sys / && $2 !~ /(^|,)rust-backend(,|$)/) {
                print "Unexpected native implementation: " $0
                failed = 1
            } END { exit failed }'
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --locked -- -D warnings
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --all-features --locked -- -D warnings
        cargo "${cargo_config[@]}" clippy --workspace --all-targets --no-default-features --locked -- -D warnings
        ;;
    build)
        shift
        cargo "${cargo_config[@]}" test --release --locked -p php-engine --lib compat::
        if [[ "$(uname -s)" == Darwin ]]; then
            # Includes Darwin CLI diagnostics and optimized stack guards.
            cargo "${cargo_config[@]}" test --release --locked -p php-cli --test compat --test workers -- --test-threads=1
        elif [[ "$(uname -s)" == Linux ]]; then
            # Exercise the GNU locale, terminal and archive paths on both architectures.
            cargo "${cargo_config[@]}" test --release --locked -p php-cli --test compat -- \
                calendar:: readline:: iconv:: strings::iconv_ zip:: bz2:: zlib:: gettext:: \
                php_src_lang::mb_encoding_recursive_stack_limit --test-threads=1
        fi
        # Build the requested distribution features last.
        cargo "${cargo_config[@]}" build --release --locked -p php-cli "$@"
        cargo "${cargo_config[@]}" test --release --locked -p php-lexer -p php-parser
        cargo "${cargo_config[@]}" test --release --locked -p php-cli --test direct_code --test server "$@"
        if [[ " $* " == *" --all-features "* || " $* " == *ext-brotli* ]]; then
            cargo "${cargo_config[@]}" test --release --locked -p php-cli --test compat "$@" -- brotli:: --test-threads=1
        fi
        binaries="${CARGO_TARGET_DIR:-target}/release"
        scripts/check_linkage.sh --audit "$binaries/php-rs" "$binaries/php-fpm"
        "$binaries/php-rs" -v
        "$binaries/php-fpm" -v
        ;;
    *)
        echo 'Usage: ci.sh lint | ci.sh build [cargo feature options]' >&2
        exit 2
        ;;
esac
