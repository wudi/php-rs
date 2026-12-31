#[test]
fn parse_ini_nul() {
    super::assert_php(
        r#"<?php
// ini_scanner.l: `<*>[^] { return 0; }` ends the scan at an unmatched
// byte, so a NUL just stops the parser where it stands
var_dump(parse_ini_string("a=1\0b=2"));
var_dump(parse_ini_string("a=1\n\0"));
var_dump(parse_ini_string("\0"));
var_dump(parse_ini_string("a\0=1"));
"#,
        r#"array(1) {
  ["a"]=>
  string(1) "1"
}
array(1) {
  ["a"]=>
  string(1) "1"
}
array(0) {
}
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn raw_label_leading_space() {
    super::assert_php(
        r#"<?php
// a leading space run is part of the LABEL match, and EAT_LEADING_WHITESPACE
// strips it (ini_scanner.l:665, 478) -- in RAW mode too
$ini = "        int = 1\n  str =  a b \n\t\ttabbed=2\n";
var_dump(parse_ini_string($ini, false, INI_SCANNER_RAW));
var_dump(parse_ini_string($ini));
"#,
        r#"array(3) {
  ["int"]=>
  string(1) "1"
  ["str"]=>
  string(3) "a b"
  ["tabbed"]=>
  string(1) "2"
}
array(3) {
  ["int"]=>
  string(1) "1"
  ["str"]=>
  string(3) "a b"
  ["tabbed"]=>
  string(1) "2"
}
"#
        .as_bytes(),
        0,
    );
}
