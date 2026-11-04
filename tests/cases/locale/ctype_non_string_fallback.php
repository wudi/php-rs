<?php
// ext/ctype/ctype.c ctype_impl: only a string is scanned; every other type is
// deprecated and ctype_fallback maps an int to one byte (or the digits/minus
// allowance) while everything else is false
$s = "abc";
$r = &$s;
var_dump(ctype_alpha($r));      // a reference is not a string
var_dump(ctype_digit(50));      // '2'
var_dump(ctype_digit(0));
var_dump(ctype_digit(255));
var_dump(ctype_digit(256));
var_dump(ctype_digit(-1));      // 255
var_dump(ctype_digit(-128));    // 128
var_dump(ctype_digit(-2345));
var_dump(ctype_print(-2345));
var_dump(ctype_graph(-2345));
var_dump(ctype_alpha(12345));
var_dump(ctype_print(10.5));
var_dump(ctype_digit(true));
var_dump(ctype_digit(null));
var_dump(ctype_digit(array(1)));
class T { function __toString(): string { return "1"; } }
var_dump(ctype_digit(new T));
var_dump(ctype_digit(""));
var_dump(ctype_cntrl("\x7f"));
var_dump(ctype_space("\x0b"));
