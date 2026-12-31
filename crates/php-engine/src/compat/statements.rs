#[test]
fn declare_encoding_after_nop() {
    super::assert_php(
        r#"<?php
// is_first_statement(allow_nop=0) for encoding: the empty statement counts
;
declare(encoding="UTF-8");
"#,
        r#"
Warning: declare(encoding=...) ignored because Zend multibyte feature is turned off by settings in /case.php on line 4

Fatal error: Encoding declaration pragma must be the very first statement in the script in /case.php on line 4
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}
