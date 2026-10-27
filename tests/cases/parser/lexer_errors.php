<?php
// Scanner errors are Parse errors: Zend raises them from the lexer, the parse
// fails at the T_ERROR token, and the message names the line the scanner
// reached (`CG(zend_lineno)`), which for a `\u{...}` escape is the end of its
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
