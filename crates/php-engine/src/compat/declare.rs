#[test]
fn encoding_directives() {
    super::assert_php(
        r#"<?php
// PHP validates declare(encoding=...) while parsing: every unsupported name
// warns, a non-literal is a CompileError, and the last supported one wins.
// The differential suite runs with -n, so multibyte scanning is off here and the
// "ignored" warning is what this case pins down.
declare(encoding = 1);
declare(encoding = 'utf-8');
declare(encoding = M_PI);
echo "unreachable\n";
"#,
        r#"
Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 6

Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 7

Fatal error: Encoding must be a literal in /case.php on line 8
"#.as_bytes(),
        255,
    );
}

#[test]
fn encoding_mixed_case() {
    super::assert_php(
        r#"<?php
/* DeClArE(ENCODING="ignored text"); */
DeClArE(EnCoDiNg = 'utf-8');
echo "decoded\n";
"#,
        r#"
Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 3
decoded
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mbstring")]
#[test]
fn script_encoding() {
    super::assert_php(
        r#"<?php
// requires: mbstring
// With multibyte scanning off, an encoding pragma is a compile warning; the
// multibyte conversion itself is covered by the multibyte scanner tests in ext/mbstring.
declare(encoding="UTF-8");
declare(encoding="ISO-8859-1");
var_dump(bin2hex("テスト"));
"#,
        r#"
Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 5

Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 6
string(18) "e38386e382b9e38388"
"#.as_bytes(),
        0,
    );
}

#[test]
fn strict_types() {
    super::assert_php(
        r#"<?php
declare(strict_types=1);
function f(int $x): int { return $x; }
try { f("5"); } catch (TypeError $e) { echo "strict caught\n"; }
echo f(5), "\n";
"#,
        b"strict caught\n5\n",
        0,
    );
}
