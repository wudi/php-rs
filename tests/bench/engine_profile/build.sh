#!/bin/sh
# Build from the workspace root. Keep benchmark instrumentation out of release.
set -eu
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
export CARGO_PROFILE_DIST_DEBUG=1
case "$(uname -s)" in
    Darwin)
        export CARGO_PROFILE_DIST_SPLIT_DEBUGINFO=packed
        cc -O2 -Wall -Wextra -Werror -c tests/bench/engine_profile/sampler.c -o "$dir/sampler.o"
        set -- -C "link-arg=$dir/sampler.o"
        ;;
    Linux) set -- ;;
    *) echo 'Requires macOS or Linux' >&2; exit 1 ;;
esac
cargo rustc --locked --profile dist -p php-cli --bin php-rs --features php-engine/jit-profile -- "$@"
