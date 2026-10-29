<?php
// Nesting diagnostics come from the scanner, at the token that closes (or at
// end of input), not from a post-hoc bracket sweep of the token stream.
function parse_error_of(string $code): string {
    try {
        eval($code);
        return "no error";
    } catch (ParseError $e) {
        return $e->getMessage() . " on line " . $e->getLine();
    }
}
echo parse_error_of("if(1 > 2"), "\n";                    // unclosed (
echo parse_error_of("[1, 2,"), "\n";                      // unclosed [
echo parse_error_of("if(1) {\n  echo '1';"), "\n";        // unclosed { on an earlier line
echo parse_error_of("(1 + 2));"), "\n";                   // unmatched )
echo parse_error_of("(1 + 2];"), "\n";                    // ] closes (
echo parse_error_of("if(1) { echo 'a'; )}"), "\n";        // ) closes {
