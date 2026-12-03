#!/bin/sh
set -eu

: "${WASI_SDK_PATH:?Set WASI_SDK_PATH to the extracted WASI SDK directory}"
export CC_wasm32_wasip1="$WASI_SDK_PATH/bin/clang"
export AR_wasm32_wasip1="$WASI_SDK_PATH/bin/llvm-ar"
# pcre2-sys 0.2 enables its native-code JIT when building bundled PCRE2.
# Its interpreter works on WASI, which has no supported SLJIT backend.
export CFLAGS_wasm32_wasip1="--sysroot=$WASI_SDK_PATH/share/wasi-sysroot -USUPPORT_JIT"
exec cargo build --release --locked --target wasm32-wasip1 -p php-rs-wasi
