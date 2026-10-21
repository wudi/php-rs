<?php
// requires: mbstring
// mb_parse_str decodes the query string, then converts name and value from
// the detected encoding to the internal one.
mb_internal_encoding("UTF-8");
mb_http_input("pass");
var_dump(mb_parse_str("a=1&b%20c=2&x%5By%5D=3&d.e=4", $r), $r);

// detection: Shift_JIS bytes, internal UTF-8
mb_internal_encoding("UTF-8");
mb_detect_order(["Shift_JIS", "UTF-8"]);
var_dump(mb_parse_str("%93%FA%96%7B%8C%EA=x", $j), $j, mb_http_input("S"));

// register_variable semantics: leading spaces, dots and spaces in keys
parse_str("  foo=bar&a.b=1&c d=2", $p);
var_dump($p);
