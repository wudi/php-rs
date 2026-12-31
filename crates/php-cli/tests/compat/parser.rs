#[test]
fn eof_line() {
    super::Case::new(
        "parser/eof_line.php",
        r#"<?php
// An error at end of file is reported on the line after the final newline.
// php -l prints to stdout; the harness compares merged output, so use eval()
// to surface the same ParseError inline.
function parse_error_of(string $code): string {
    try {
        eval($code);
        return "no error";
    } catch (ParseError $e) {
        return $e->getMessage() . " on line " . $e->getLine();
    }
}
echo parse_error_of("echo 1\n"), "\n";
echo parse_error_of("echo 1"), "\n";
echo parse_error_of("echo 1\n\n"), "\n";
"#,
    )
    .check(
        r#"syntax error, unexpected end of file, expecting "," or ";" on line 2
syntax error, unexpected end of file, expecting "," or ";" on line 1
syntax error, unexpected end of file, expecting "," or ";" on line 3
"#
        .as_bytes(),
        0,
    );
}
