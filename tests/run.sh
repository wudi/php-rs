#!/bin/bash
# Compare php-rs with reference PHP to flag output and exit-status differences.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release/php-rs"
REF="${REF_PHP:-$ROOT/target/php-reference-8.5.14-dev/sapi/cli/php}"
[ -x "$REF" ] || { echo "Reference PHP missing: $REF (see scripts/build_reference_php.py)" >&2; exit 1; }
[ -x "$BIN" ] || { echo "Build php-rs with cargo build --release first" >&2; exit 1; }
# -n skips php.ini, so load the shared extensions php-rs implements when the
# reference build has them as shared objects.
EXT_DIR="$("$REF" -n -r 'echo ini_get("extension_dir");')"
REF_ARGS=(-n)
for e in ctype mbstring tokenizer iconv; do
  [ -f "$EXT_DIR/$e.so" ] && REF_ARGS+=(-d "extension=$e")
done
REF_MODS="$("$REF" "${REF_ARGS[@]}" -m)"
pass=0; fail=0; skip=0
CASES=("$@")
if [ "${#CASES[@]}" -eq 0 ]; then CASES=(tests/cases); fi
for path in "${CASES[@]}"; do
  [ -e "$path" ] || { echo "Test path missing: $path" >&2; exit 1; }
done
command -v python3 >/dev/null || { echo "python3 is required" >&2; exit 1; }
RESULTS="$(mktemp -d)" || exit 1
trap 'rm -rf "$RESULTS"' EXIT
# Reuse the PHPT runner's timeout handling; GNU timeout is not installed on
# stock macOS. Equal output must not hide a differing exit status.
timed_run() {
  python3 - "$ROOT" "$@" <<'PY'
import os, sys
sys.path.insert(0, os.path.join(sys.argv[1], "scripts"))
import phpt
cmd = sys.argv[2:]
out = phpt.run(cmd, os.getcwd(), 30)
if out is None:
    sys.exit(1)  # A timeout must fail even when both interpreters time out.
else:
    sys.stdout.buffer.write(out + b"\0EXIT_STATUS=" + str(out.returncode).encode())
PY
}
while IFS= read -r f; do
  # a "// requires: ext1 ext2" line skips the case when the reference lacks one
  req="$(sed -n 's|^// requires: *||p' "$f" | head -1)"
  missing=""
  for e in $req; do grep -qix "$e" <<<"$REF_MODS" || missing="$e"; done
  if [ -n "$missing" ]; then
    skip=$((skip+1)); continue
  fi
  # compare stdout+stderr merged (php CLI writes fatals to stderr)
  # 30s, not 10s: recursion/var_dump_depth.php legitimately takes ~9s and
  # turns into a false FAIL whenever parallel agents' builds load the machine.
  if timed_run "$BIN" -n --run "$f" >"$RESULTS/actual" 2>&1 &&
     timed_run "$REF" "${REF_ARGS[@]}" "$f" >"$RESULTS/reference" 2>&1 &&
     diff -q "$RESULTS/actual" "$RESULTS/reference" >/dev/null; then
    pass=$((pass+1))
  else
    echo "FAIL $f"
    fail=$((fail+1))
  fi
done < <(find "${CASES[@]}" -name '*.php' | sort)
echo "passed $pass, failed $fail, skipped $skip"
[ "$fail" -eq 0 ]
