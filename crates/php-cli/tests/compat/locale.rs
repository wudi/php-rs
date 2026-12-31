#[test]
fn ctype_non_string_fallback() {
    super::Case::new("locale/ctype_non_string_fallback.php", r#"<?php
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
"#)
        .check(r#"bool(true)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 8
bool(true)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 9
bool(false)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 10
bool(false)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 11
bool(true)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 12
bool(false)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 13
bool(false)

Deprecated: ctype_digit(): Argument of type int will be interpreted as string in the future in Standard input code on line 14
bool(false)

Deprecated: ctype_print(): Argument of type int will be interpreted as string in the future in Standard input code on line 15
bool(true)

Deprecated: ctype_graph(): Argument of type int will be interpreted as string in the future in Standard input code on line 16
bool(true)

Deprecated: ctype_alpha(): Argument of type int will be interpreted as string in the future in Standard input code on line 17
bool(false)

Deprecated: ctype_print(): Argument of type float will be interpreted as string in the future in Standard input code on line 18
bool(false)

Deprecated: ctype_digit(): Argument of type bool will be interpreted as string in the future in Standard input code on line 19
bool(false)

Deprecated: ctype_digit(): Argument of type null will be interpreted as string in the future in Standard input code on line 20
bool(false)

Deprecated: ctype_digit(): Argument of type array will be interpreted as string in the future in Standard input code on line 21
bool(false)

Deprecated: ctype_digit(): Argument of type T will be interpreted as string in the future in Standard input code on line 23
bool(false)
bool(false)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn setlocale() {
    #[cfg(target_os = "linux")]
    let expected = r#"string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
bool(false)
bool(false)
string(1) "C"
string(7) "C.UTF-8"
string(166) "LC_CTYPE=C;LC_NUMERIC=C;LC_TIME=C.UTF-8;LC_COLLATE=C;LC_MONETARY=C;LC_MESSAGES=C;LC_PAPER=C;LC_NAME=C;LC_ADDRESS=C;LC_TELEPHONE=C;LC_MEASUREMENT=C;LC_IDENTIFICATION=C"
string(1) "C"
string(1) "C"
string(1) "C"
int(6)
int(3)
int(0)
int(4)
int(1)
int(2)
int(5)
int(4)
int(3)
int(0)
int(1)
int(2)
int(6)
int(8)
int(0)
int(1)
int(2)
int(2)
int(1)
int(1)
int(3)
int(2)
int(0)
int(0)
int(1)
int(4194304)
int(0)
int(4)
int(128)
int(1)
int(2)
int(1)
int(256)
int(0)
int(1)
int(2)
int(8)
int(2)
int(8)
int(5)
int(14)
int(80514)
string(3) "cli"
float(1.4142135623730951)
float(INF)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#;
    #[cfg(not(target_os = "linux"))]
    let expected = r#"string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
string(1) "C"
bool(false)
bool(false)
string(5) "POSIX"
string(7) "C.UTF-8"
string(37) "POSIX/POSIX/POSIX/POSIX/C.UTF-8/POSIX"
string(1) "C"
string(1) "C"
string(15) "C/POSIX/C/C/C/C"
int(0)
int(1)
int(2)
int(3)
int(4)
int(5)
int(6)
int(4)
int(3)
int(0)
int(1)
int(2)
int(6)
int(8)
int(0)
int(1)
int(2)
int(2)
int(1)
int(1)
int(3)
int(2)
int(0)
int(0)
int(1)
int(4194304)
int(0)
int(4)
int(128)
int(1)
int(2)
int(1)
int(256)
int(0)
int(1)
int(2)
int(8)
int(2)
int(8)
int(5)
int(14)
int(80514)
string(3) "cli"
float(1.4142135623730951)
float(INF)
bool(false)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
"#;
    super::Case::new("locale/setlocale.php", r#"<?php
// requires: ctype
var_dump(setlocale(LC_ALL, 'C'));
var_dump(setlocale(LC_CTYPE, 'C'));
var_dump(setlocale(LC_NUMERIC, 'C'));
var_dump(setlocale(LC_ALL, 0));
var_dump(setlocale(LC_MONETARY, 'C'));
var_dump(setlocale(LC_ALL, 0));
var_dump(setlocale(LC_ALL, 'nonexistent_locale_xyz'));
var_dump(setlocale(999, 'C'));
var_dump(setlocale(LC_ALL, 'POSIX'));
var_dump(setlocale(LC_TIME, 'C.UTF-8'));
var_dump(setlocale(LC_ALL, 0));
var_dump(setlocale(LC_ALL, ["nonexistent", "C"]));
var_dump(setlocale(LC_ALL, 0));
setlocale(LC_ALL, 'C');
setlocale(LC_CTYPE, 'POSIX');
var_dump(setlocale(LC_ALL, 0));
var_dump(LC_ALL, LC_COLLATE, LC_CTYPE, LC_MONETARY, LC_NUMERIC, LC_TIME, LC_MESSAGES);
var_dump(SORT_ASC, SORT_DESC, SORT_REGULAR, SORT_NUMERIC, SORT_STRING, SORT_NATURAL, SORT_FLAG_CASE);
var_dump(STR_PAD_LEFT, STR_PAD_RIGHT, STR_PAD_BOTH);
var_dump(ARRAY_FILTER_USE_KEY, ARRAY_FILTER_USE_BOTH, COUNT_RECURSIVE);
var_dump(ENT_QUOTES, ENT_COMPAT, ENT_NOQUOTES, ENT_HTML401, PHP_ROUND_HALF_UP);
var_dump(JSON_THROW_ON_ERROR, JSON_ERROR_NONE, JSON_ERROR_SYNTAX, JSON_PRETTY_PRINT);
var_dump(PREG_PATTERN_ORDER, PREG_SET_ORDER, PREG_SPLIT_NO_EMPTY, PREG_OFFSET_CAPTURE);
var_dump(SEEK_SET, SEEK_CUR, SEEK_END, FILE_APPEND, LOCK_EX);
var_dump(PHP_MAJOR_VERSION, PHP_MINOR_VERSION, PHP_RELEASE_VERSION, PHP_VERSION_ID, PHP_SAPI);
var_dump(M_SQRT2, INF);
var_dump(is_finite(INF), is_nan(NAN));
var_dump(ctype_digit('123'), ctype_digit('12a'), ctype_digit(''), ctype_alpha('ab'), ctype_alpha('a1'));
var_dump(ctype_upper('AB'), ctype_lower('ab'), ctype_alnum('a1'), ctype_punct('!'), ctype_space(" \t"));
var_dump(ctype_print('a '), ctype_graph('a'), ctype_xdigit('1aF'), ctype_cntrl("\n"));
"#)
        .check(expected.as_bytes(), 0);
}
