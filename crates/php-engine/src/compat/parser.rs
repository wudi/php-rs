#[test]
fn bad_character() {
    super::assert_php(
        r#"<?php
// The unexpected byte and the expected tokens depend on the parser lookahead.
foreach ([
    "\x7F echo ;",
    "echo 1;\n\x01",
    "function f\x7F() {}",
    "function f(\r\x7F",
    "class C { \x01 }",
    "namespace N \x7F",
    "switch (1) { \x7F",
    "echo \x00;",
    "\$a\x7Fb = 3;",
    "\$a\x01b = 3;",
    "\$a = ;",
    "\$a = \"\x7F\";",
    // Earlier parser and scanner errors take precedence.
    "\$a = ;\n\$b\x7Fc = 3;",
    "echo 08;\x7F",
    "echo \x7F 08;",
] as $code) {
    try {
        eval($code);
        echo "ok\n";
    } catch (ParseError $e) {
        echo $e->getMessage(), " line ", $e->getLine(), "\n";
    }
}
"#,
        r#"syntax error, unexpected character 0x7F, expecting end of file line 1
syntax error, unexpected character 0x01, expecting end of file line 2
syntax error, unexpected character 0x7F, expecting "(" line 1
syntax error, unexpected character 0x7F, expecting variable line 2
syntax error, unexpected character 0x01, expecting "function" line 1
syntax error, unexpected character 0x7F, expecting "{" line 1
syntax error, unexpected character 0x7F, expecting "case" or "default" or "}" line 1
syntax error, unexpected character 0x00 line 1
syntax error, unexpected character 0x7F line 1
syntax error, unexpected character 0x01 line 1
syntax error, unexpected token ";" line 1
ok
syntax error, unexpected token ";" line 1
Invalid numeric literal line 1
syntax error, unexpected character 0x7F line 1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn case_insensitive_keywords() {
    super::assert_php(
        r#"<?php
// Keywords are case-insensitive; names and property names are not.
Interface ExtendsIterator extends Iterator {
}
Class IteratorImpl implements Iterator {
    PUBLIC function next(): void {}
    PUBLIC function key(): mixed {}
    PUBLIC function rewind(): void {}
    PUBLIC function current(): mixed {}
    PUBLIC function valid(): bool {}
}
Class ExtendsIteratorImpl extends IteratorImpl {
}
FOREACH ([1, 2] AS $k => $v) {
    ECHO $k, '=', $v, "\n";
}
SWITCH (1) {
    CASE 1:
        ECHO "one\n";
        BREAK;
    DEFAULT:
        ECHO "other\n";
}
TRY {
    THROW NEW Exception('x');
} CATCH (Exception $e) {
    ECHO $e->getMessage(), "\n";
} FINALLY {
    ECHO "finally\n";
}
$o = NEW stdClass;
$o->PUBLIC = 3;
ECHO $o->PUBLIC, "\n";
ECHO (INT) '4', (STRING) 5, (ARRAY) 'x' === ['x'] ? 'y' : 'n', "\n";
ECHO __CLASS__ === __class__ ? "magic\n" : "no\n";
VAR_DUMP(__LINE__ === __line__);
class C { CONST X = 1; PUBLIC STATIC $S = 2; }
ECHO C::X, C::$S, "\n";
VAR_DUMP((new ReflectionClass('ExtendsIterator'))->isInterface());
VAR_DUMP((new ReflectionClass('ExtendsIteratorImpl'))->isIterateable());
"#,
        b"0=1\n1=2\none\nx\nfinally\n3\n45y\nmagic\nbool(true)\n12\nbool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn expecting_clause() {
    super::assert_php(
        r#"<?php
// A syntax error repeats bison's ", expecting ..." clause: the terminals its
// state table accepts, in grammar-declaration order, capped at four. The list is
// produced by replaying the token stream over the same LALR(1) automaton, which
// is why default reductions still land the error where PHP reports it.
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
"#,
        r#"syntax error, unexpected string content "", expecting "-" or identifier or variable or number
syntax error, unexpected integer "2", expecting ")"
syntax error, unexpected integer "2", expecting "," or ";"
syntax error, unexpected end of file, expecting "abstract" or "final" or "readonly" or "class"
syntax error, unexpected end of file
syntax error, unexpected end of file, expecting "{"
syntax error, unexpected token ";"
syntax error, unexpected token ";"
syntax error, unexpected integer "2", expecting ")"
"#.as_bytes(),
        0,
    );
}

#[test]
fn lexer_errors() {
    super::assert_php(
        r#"<?php
// Scanner errors are Parse errors: PHP raises them from the lexer, the parse
// fails at the T_ERROR token, and the message names the line the scanner
// reached (`CG(lineno)`), which for a `\u{...}` escape is the end of its
// string chunk rather than the line the escape sits on.
function parse_error_of(string $code): string {
    try {
        eval($code);
        return "no error";
    } catch (ParseError $e) {
        return $e->getMessage() . " on line " . $e->getLine();
    }
}

echo parse_error_of('$x = 08;'), "\n";              // invalid octal
echo parse_error_of('$x = 09;'), "\n";              // still the first bad digit
echo parse_error_of('$x = 0_8;'), "\n";             // underscores are stripped first
echo parse_error_of('$x = 08.5;'), "\n";            // a float never reaches the check
echo parse_error_of('$x = 0x08;'), "\n";            // hex is not octal
echo parse_error_of('var_dump("\u{}");'), "\n";     // empty codepoint
echo parse_error_of('var_dump("\u{+41}");'), "\n";  // sign is not hex
echo parse_error_of('var_dump("\u{41 }");'), "\n";  // space is not hex
echo parse_error_of('var_dump("\u{41");'), "\n";    // unterminated
echo parse_error_of('var_dump("\u{110000}");'), "\n"; // 21 bits only
echo parse_error_of('var_dump("\u{ffffffffffffffffff}");'), "\n"; // overflow
echo parse_error_of('var_dump("\u{41}\u{d800}");'), "\n"; // valid, surrogates included
echo parse_error_of('var_dump("\u");'), "\n";       // no `{`: literal
echo parse_error_of('$x = 1; $s = "a\u{}b$x";'), "\n"; // later chunk, same line
echo parse_error_of('$x = 1; $s = "a\u{}b$x"; $t = "c\u{}d";'), "\n"; // first one wins
echo parse_error_of("/* never closed\nstill inside"), "\n";
echo parse_error_of('$x = 08; $y = ;'), "\n";       // scanner error beats the syntax error
echo parse_error_of('$x = ; $y = 08;'), "\n";       // the syntax error comes first
echo parse_error_of('$s = <<<EOT
a\u{}b
EOT;'), "\n";
echo parse_error_of("\$s = <<<'EOT'\na\\u{}b\nEOT;\n"), "\n"; // nowdoc keeps it literal
echo parse_error_of("echo \"a\nb\\u{}c\";"), "\n";  // chunk end is on line 2
echo parse_error_of("echo \"a\\u{}b\nc\nd\";"), "\n"; // escape on line 1, chunk ends on line 3
"#,
        b"Invalid numeric literal on line 1\nInvalid numeric literal on line 1\nInvalid numeric literal on line 1\nno error\nno error\nInvalid UTF-8 codepoint escape sequence on line 1\nInvalid UTF-8 codepoint escape sequence on line 1\nInvalid UTF-8 codepoint escape sequence on line 1\nInvalid UTF-8 codepoint escape sequence on line 1\nInvalid UTF-8 codepoint escape sequence: Codepoint too large on line 1\nInvalid UTF-8 codepoint escape sequence: Codepoint too large on line 1\nstring(4) \"A\xed\xa0\x80\"\nno error\nstring(2) \"\\u\"\nno error\nInvalid UTF-8 codepoint escape sequence on line 1\nInvalid UTF-8 codepoint escape sequence on line 1\nUnterminated comment starting line 1 on line 1\nInvalid numeric literal on line 1\nsyntax error, unexpected token \";\" on line 1\nInvalid UTF-8 codepoint escape sequence on line 2\nno error\nInvalid UTF-8 codepoint escape sequence on line 2\nInvalid UTF-8 codepoint escape sequence on line 1\n",
        0,
    );
}

#[test]
fn nesting_errors() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"Unclosed '(' on line 1
Unclosed '[' on line 1
Unclosed '{' on line 1 on line 2
Unmatched ')' on line 1
Unclosed '(' does not match ']' on line 1
Unclosed '{' does not match ')' on line 1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn real_cast_removed() {
    super::assert_php(
        r#"<?php
// language_scanner.l: (real) is removed and reported as a ParseError
// while scanning, so it can never reach the compiler.
try {
    eval('var_dump((real) 42);');
} catch (ParseError $e) {
    echo get_class($e), ": ", $e->getMessage(), " line ", $e->getLine(), "\n";
}
echo "after\n";
"#,
        b"ParseError: The (real) cast has been removed, use (float) instead line 1\nafter\n",
        0,
    );
}

#[test]
fn token_lines() {
    super::assert_php(
        r#"<?php
foreach (["\n", "\r\n", "\r"] as $newline) {
    $source = implode($newline, [
        '/* first',
        '   second */',
        'return function () {',
        '    return __LINE__;',
        '};',
    ]);
    $closure = eval($source);
    $info = new ReflectionFunction($closure);
    echo $info->getStartLine(), ' ', $closure(), ' ', $info->getEndLine(), "\n";
}
"#,
        b"3 4 5\n3 4 5\n3 4 5\n",
        0,
    );
}
