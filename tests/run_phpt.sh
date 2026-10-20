#!/bin/bash
DIR="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PHP_RS:-$ROOT/target/release/php-rs}"
pass=0; fail=0; skip=0; xfail=""
for f in "$DIR"/*.phpt; do
  if grep -q -e '--SKIPIF--' -e '--POST--' -e '--GET--' -e '--CGI--' -e '--STDIN--' -e '--EXPECT_EXTERNAL--' -e '--EXPECTF--' -e '--EXPECTREGEX--' -e '--CLEAN--' "$f"; then
    skip=$((skip+1)); continue
  fi
  file_body=$(awk '/^--FILE--$|^--FILEEOF--$/{flag=1;next} /^--[A-Z]+--$/{flag=0} flag' "$f")
  ini=()
  while IFS= read -r line; do
    [ -n "$line" ] && ini+=( -d "$line" )
  done < <(awk '/^--INI--$/{flag=1;next} /^--[A-Z]+--$/{flag=0} flag' "$f" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -v -e '^$' -e '^;')
  awk '/^--EXPECT--$/{flag=1;next} flag' "$f" > /tmp/phpt_expected.txt
  SB=$(mktemp -d)
  cp "$DIR"/*.php "$DIR"/*.inc "$DIR"/*.txt "$DIR"/*.dat "$SB"/ 2>/dev/null
  cp -R "$DIR"/constants "$DIR"/include_files "$SB"/ 2>/dev/null
  printf '%s' "$file_body" > "$SB/case.php"
  (cd "$SB" && timeout 5 "$BIN" "${ini[@]}" --run case.php) > /tmp/phpt_actual.txt 2>&1
  rm -rf "$SB"
  # run-tests normalizes CRLF and trims leading/trailing whitespace on both
  # sides (trim() strips \n AND spaces/tabs at the string edges only)
  tr -d '\r' < /tmp/phpt_actual.txt | sed '/./,$!d' | perl -pe 's/^\s+// if $. == 1; s/[ \t]+$//' > /tmp/phpt_actual_lf.txt
  tr -d '\r' < /tmp/phpt_expected.txt | sed '/./,$!d' | perl -pe 's/^\s+// if $. == 1; s/[ \t]+$//' > /tmp/phpt_expected_lf.txt
  if [ "$(cat /tmp/phpt_actual_lf.txt)" = "$(cat /tmp/phpt_expected_lf.txt)" ]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); xfail="$xfail $f"
  fi
done
echo "passed $pass, failed $fail, skipped $skip"
[ -n "$xfail" ] && echo "$xfail" | tr ' ' '\n' | grep -v '^$' | head -50
[ "$fail" -eq 0 ]
