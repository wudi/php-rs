#!/bin/bash
# Compare the dylibs php-rs loads against the ones the reference php loads.
# Two bug classes this catches, both of which shipped before it existed:
#   - a hardcoded version string beating the live library (PCRE_VERSION 10.46 vs 10.49)
#   - a link path flipping a library to a different copy (SDK libcurl 8.7.1 vs
#     Homebrew libcurl 8.22.0, which silently changed curl_version())
# The recorded "current version" is the version at link time, so a mismatch there
# is only a note; a different *path* for the same library name is a failure.
# ext/odbc and PDO_ODBC link Homebrew unixODBC (`libodbc.2.dylib`), the same
# path the reference PHP records. A path mismatch for libodbc is a failure.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${1:-$ROOT/target/release/php-rs}"
REF="${REF_PHP:-/opt/homebrew/bin/php}"

deps() { otool -L "$1" | tail -n +2 | sed 's/^[[:space:]]*//' | awk '{print $1, $5}'; }

fail=0
# basename -> "path version" per binary
while read -r name refpath refver; do
  ours=$(deps "$BIN" | awk -v n="$name" '$1 ~ ("/" n "$") {print $1, $2}')
  [ -z "$ours" ] && continue
  ourpath=${ours% *}; ourver=${ours#* }
  if [ "$ourpath" != "$refpath" ]; then
    echo "DIFFERS  $name"
    echo "         ref  $refpath ($refver)"
    echo "         ours $ourpath ($ourver)"
    fail=1
  elif [ "$ourver" != "$refver" ]; then
    echo "note     $name same path, link-time version ref=$refver ours=$ourver"
  fi
done < <(deps "$REF")

echo "--- linked by the reference, not by php-rs (expected: extensions not yet ported) ---"
T=$(mktemp -d /tmp/php-rs-linkage-XXXXXX)
deps "$REF" | awk '{n=$1; sub(/.*\//,"",n); print n}' | sort > "$T/ref"
deps "$BIN" | awk '{n=$1; sub(/.*\//,"",n); print n}' | sort > "$T/ours"
comm -23 "$T/ref" "$T/ours" | tr '\n' ' '
echo
rm -rf "$T"
[ "$fail" -eq 0 ] && echo "linkage OK"
exit "$fail"
