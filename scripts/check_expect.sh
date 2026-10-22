#!/bin/bash
# Does the REFERENCE php itself agree with a .phpt's own --EXPECT--?
# A "failure" in a differential run where this prints MISMATCH is a stale test,
# not a php-rs bug. usage: check_expect.sh file.phpt...
REF=${REF_PHP:-/opt/homebrew/bin/php}
BIN=${PHP_RS:-$(dirname "$0")/../target/release/php-rs}
status=0
for f in "$@"; do
  SB=$(mktemp -d)
  # fixtures the test includes by relative path
  cp "$(dirname "$f")"/*.php "$(dirname "$f")"/*.inc "$(dirname "$f")"/*.txt "$(dirname "$f")"/*.dat "$SB"/ 2>/dev/null
  cp -R "$(dirname "$f")"/constants "$(dirname "$f")"/include_files "$(dirname "$f")"/data "$SB"/ 2>/dev/null
  awk '/^--FILE--$|^--FILEEOF--$/{f=1;next} /^--[A-Z]+--$/{f=0} f' "$f" > "$SB/case.php"
  awk '/^--EXPECT--$/{f=1;next} /^--[A-Z]+--$/{f=0} f' "$f" > "$SB/expect.txt"
  # --EXPECTF-- patterns, if the test uses that form
  if [ ! -s "$SB/expect.txt" ]; then
    awk '/^--EXPECTF--$/{f=1;next} /^--[A-Z]+--$/{f=0} f' "$f" > "$SB/expectf.txt"
    [ -s "$SB/expectf.txt" ] && sed -e 's/%d/[0-9-]*/g' -e 's/%s/.*/g' -e 's/%f/[0-9.eE+-]*/g' \
      -e 's/%x/[0-9a-fA-F]*/g' -e 's/%c/./g' -e 's/%[aeAE]/.*/g' -e 's/(.*)/.*/g' "$SB/expectf.txt" > "$SB/expect.txt"
  fi
  ini=()
  while IFS= read -r line; do
    [ -n "$line" ] && ini+=( -d "$line" )
  done < <(awk '/^--INI--$/{f=1;next} /^--[A-Z]+--$/{f=0} f' "$f" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -v -e '^$' -e '^;')
  ( cd "$SB" && timeout 20 "$REF" -n "${ini[@]}" case.php > ref.txt 2>&1 )
  if cmp -s "$SB/ref.txt" "$SB/expect.txt"; then
    echo "OK        $(basename "$f")"
  else
    echo "MISMATCH  $(basename "$f")   (reference disagrees with its own --EXPECT--)"
    status=1
  fi
  rm -rf "$SB"
done
exit $status
