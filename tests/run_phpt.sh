#!/bin/bash
DIR="$1"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${PHP_RS:-$ROOT/target/release/php-rs}"
pass=0; fail=0; skip=0; xfail=""
for f in "$DIR"/*.phpt; do
  if grep -q -e '--SKIPIF--' -e '--POST--' -e '--GET--' -e '--CGI--' -e '--STDIN--' -e '--EXPECT_EXTERNAL--' -e '--EXPECTREGEX--' -e '--CLEAN--' "$f"; then
    skip=$((skip+1)); continue
  fi
  file_body=$(awk '/^--FILE--$|^--FILEEOF--$/{flag=1;next} /^--[A-Z]+--$/{flag=0} flag' "$f")
  ini=()
  while IFS= read -r line; do
    [ -n "$line" ] && ini+=( -d "$line" )
  done < <(awk '/^--INI--$/{flag=1;next} /^--[A-Z]+--$/{flag=0} flag' "$f" | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//' | grep -v -e '^$' -e '^;')
  if grep -q '^--EXPECTF--$' "$f"; then
    # expectf_to_regex: preg_quote the literal parts, substitute the placeholders
    awk '/^--EXPECTF--$/{flag=1;next} flag' "$f" | perl -0777 -p "$ROOT/scripts/expectf.pl" > /tmp/phpt_expected.txt
    EXPECT_RE=1
  else
    awk '/^--EXPECT--$/{flag=1;next} flag' "$f" > /tmp/phpt_expected.txt
    EXPECT_RE=0
  fi
  SB=$(mktemp -d)
  cp "$DIR"/*.php "$DIR"/*.inc "$DIR"/*.txt "$DIR"/*.dat "$SB"/ 2>/dev/null
  cp -R "$DIR"/constants "$DIR"/include_files "$SB"/ 2>/dev/null
  printf '%s' "$file_body" > "$SB/case.php"
  extra=()
  while IFS= read -r line; do
    extra+=( $line )
  done < <(awk '/^--ARGS--$/{flag=1;next} /^--[A-Z]+--$/{flag=0} flag' "$f")
  (cd "$SB" && timeout 5 "$BIN" "${ini[@]}" case.php "${extra[@]}") > /tmp/phpt_actual.txt 2>&1
  rm -rf "$SB"
  # run-tests normalizes CRLF and trims leading/trailing whitespace on both
  # sides (trim() strips \n AND spaces/tabs at the string edges only)
  LC_ALL=C tr -d '\r' < /tmp/phpt_actual.txt | sed '/./,$!d' | perl -pe 's/^\s+// if $. == 1; s/[ \t]+$//' > /tmp/phpt_actual_lf.txt
  LC_ALL=C tr -d '\r' < /tmp/phpt_expected.txt | sed '/./,$!d' | perl -pe 's/^\s+// if $. == 1; s/[ \t]+$//' > /tmp/phpt_expected_lf.txt
  if [ "$EXPECT_RE" = 1 ]; then
    # run-tests anchors the EXPECTF regex: /^...$/s over the trimmed output
    perl -0777 -e '
      open(my $a, "<", $ARGV[0]); local $/; my $out = <$a>; close $a;
      open(my $e, "<", $ARGV[1]); my $re = <$e>; close $e;
      $out =~ s/^\s+//; $out =~ s/\s+$//;
      $re =~ s/^\s+//; $re =~ s/\s+$//;
      exit($out =~ /\A$re\z/s ? 0 : 1);
    ' /tmp/phpt_actual_lf.txt /tmp/phpt_expected.txt
    ok=$?
  else
    [ "$(cat /tmp/phpt_actual_lf.txt)" = "$(cat /tmp/phpt_expected_lf.txt)" ]; ok=$?
  fi
  if [ "$ok" -eq 0 ]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); xfail="$xfail $f"
  fi
done
echo "passed $pass, failed $fail, skipped $skip"
[ -n "$xfail" ] && echo "$xfail" | tr ' ' '\n' | grep -v '^$' | head -50
[ "$fail" -eq 0 ]
