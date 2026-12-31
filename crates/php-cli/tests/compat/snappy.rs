//! Observations from PHP 8.5 with the snappy extension under -n.

#[test]
fn basic() {
    super::Case::new("snappy/basic.php", r#"<?php
var_dump(phpversion('snappy'));
var_dump(bin2hex(snappy_compress('')));
var_dump(bin2hex(snappy_compress("A small string to compress\n")));
var_dump(snappy_uncompress("\x00"));
var_dump(snappy_uncompress(base64_decode('sAI4c25hcHB5IGZpeHR1cmUg/g8A/g8A/g8A/g8Acg8ADHRhaWw=')) === str_repeat("snappy fixture ", 20) . "tail");
$noise = '';
for ($i = 0; $i < 3000; $i++) { $noise .= md5((string) $i, true); }
foreach ([$noise, str_repeat('ab', 100000), $noise . $noise, str_repeat("\0", 70000)] as $plain) {
    var_dump(snappy_uncompress(snappy_compress($plain)) === $plain);
}
var_dump(strlen(snappy_compress(str_repeat('abc', 1000))) < 300);
$ref = 'by reference';
$r = &$ref;
var_dump(snappy_uncompress(snappy_compress($ref)));
var_dump((string) new ReflectionFunction('snappy_compress'));
"#)
        .check(r#"string(5) "0.2.3"
string(2) "00"
string(58) "1b684120736d616c6c20737472696e6720746f20636f6d70726573730a"
string(0) ""
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(12) "by reference"
string(124) "Function [ <internal:snappy> function snappy_compress ] {

  - Parameters [1] {
    Parameter #0 [ <required> $data ]
  }
}
"
"#.as_bytes(), 0);
}

#[test]
fn errors() {
    super::Case::new("snappy/errors.php", r#"<?php
foreach ([123, null, 1.5, [], true] as $bad) {
    var_dump(snappy_compress($bad), snappy_uncompress($bad));
}
$cases = ['', "\x80", "\xff\xff\xff\xff\x10", "\xff\xff\xff\xff\xff\x01", "\x80\x00", "\x05", "\x05\x08abc",
    "\x02\x08abc", "\x05\x00a\x01\x00", "\x05\x00a\x01\x02", "\x05\x00a\x01", "\x05\x00a\x0e\x01",
    "\x05\x00a\x0f\x01\x00\x00", "\x05\x00a\x0f\x01\x00\x00\x00", "\x05\x00a\x0e\x01\x00",
    "\x01\xf0", "\x01\xf0\x00a", "\x01\xfc\xff\xff\xff\xffa", "\x00\x00a"];
foreach ($cases as $case) {
    echo bin2hex($case), "\n";
    var_dump(snappy_uncompress($case));
}
try { snappy_compress(); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { snappy_uncompress('a', 'b'); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
"#)
        .check(r#"
Warning: snappy_compress : expects parameter to be string. in Standard input code on line 3

Warning: snappy_uncompress : expects parameter to be string. in Standard input code on line 3
bool(false)
bool(false)

Warning: snappy_compress : expects parameter to be string. in Standard input code on line 3

Warning: snappy_uncompress : expects parameter to be string. in Standard input code on line 3
bool(false)
bool(false)

Warning: snappy_compress : expects parameter to be string. in Standard input code on line 3

Warning: snappy_uncompress : expects parameter to be string. in Standard input code on line 3
bool(false)
bool(false)

Warning: snappy_compress : expects parameter to be string. in Standard input code on line 3

Warning: snappy_uncompress : expects parameter to be string. in Standard input code on line 3
bool(false)
bool(false)

Warning: snappy_compress : expects parameter to be string. in Standard input code on line 3

Warning: snappy_uncompress : expects parameter to be string. in Standard input code on line 3
bool(false)
bool(false)


Warning: snappy_uncompress : output length error in Standard input code on line 11
bool(false)
80

Warning: snappy_uncompress : output length error in Standard input code on line 11
bool(false)
ffffffff10

Warning: snappy_uncompress : output length error in Standard input code on line 11
bool(false)
ffffffffff01

Warning: snappy_uncompress : output length error in Standard input code on line 11
bool(false)
8000
string(0) ""
05

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0508616263

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0208616263

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0500610100

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0500610102

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
05006101

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0500610e01

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0500610f010000

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
0500610f01000000
string(5) "aaaaa"
0500610e0100
string(5) "aaaaa"
01f0

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
01f00061
string(1) "a"
01fcffffffff61

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
000061

Warning: snappy_uncompress : data error in Standard input code on line 11
bool(false)
snappy_compress() expects exactly 1 argument, 0 given
snappy_uncompress() expects exactly 1 argument, 2 given
"#.as_bytes(), 0);
}
