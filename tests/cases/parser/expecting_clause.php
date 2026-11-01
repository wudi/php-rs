<?php
// A syntax error repeats bison's ", expecting ..." clause: the terminals its
// state table accepts, in grammar-declaration order, capped at four. The list is
// produced by replaying the token stream over the same LALR(1) automaton, which
// is why default reductions still land the error where Zend reports it.
function parse_error_of(string $code): string {
    try {
        eval($code);
        return "no error";
    } catch (ParseError $e) {
        return $e->getMessage();
    }
}
echo parse_error_of('echo "$arr[\'foo\']";'), "\n";  // interpolation: 4 tokens
echo parse_error_of("foo(1 2);"), "\n";              // one token
echo parse_error_of("echo 1 2;"), "\n";              // two, punctuation quoted
echo parse_error_of("abstract"), "\n";               // keyword literals
echo parse_error_of("class C extends"), "\n";        // name kinds
echo parse_error_of("use Foo\\"), "\n";
echo parse_error_of('$a = ;'), "\n";                 // too many: no clause
echo parse_error_of('$a = 1 + ;'), "\n";             // too many: no clause
echo parse_error_of("foo(1 2"), "\n";                // unclosed wins over the clause
