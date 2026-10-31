<?php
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
