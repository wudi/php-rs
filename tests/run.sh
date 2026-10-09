#!/bin/bash
# Differential test runner: php-rs vs reference php, byte-identical output.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release/php-rs"
REF="${REF_PHP:-/opt/homebrew/bin/php}"
pass=0; fail=0
while IFS= read -r f; do
  # compare stdout+stderr merged (php CLI writes fatals to stderr)
  if diff -q <(timeout 10 "$BIN" --run "$f" 2>&1) <(timeout 10 "$REF" -n "$f" 2>&1) >/dev/null; then
    pass=$((pass+1))
  else
    echo "FAIL $f"
    fail=$((fail+1))
  fi
done < <(find tests/cases -name '*.php' | sort)
echo "passed $pass, failed $fail"
[ "$fail" -eq 0 ]
