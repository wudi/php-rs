<?php
// requires: tokenizer

// ---- the module surface (extension_loaded/phpversion/get_loaded_extensions)
var_dump(extension_loaded('tokenizer'));
var_dump(extension_loaded('Tokenizer'));
var_dump(phpversion('tokenizer'));
var_dump(in_array('tokenizer', get_loaded_extensions(), true));
var_dump(get_extension_funcs('tokenizer'));

$r = new ReflectionExtension('tokenizer');
var_dump($r->getVersion());
var_dump(array_keys($r->getFunctions()));
var_dump($r->getClassNames());
var_dump(count($r->getConstants()));

// ---- token_name: canonical names, chars, unknown ids
var_dump(token_name(T_LNUMBER), token_name(T_DOUBLE_COLON), token_name(TOKEN_PARSE));
var_dump(token_name(65), token_name(0), token_name(256), token_name(100000), token_name(-1));

// ---- token_get_all returns [id, text, line] above 256 and strings below
foreach (token_get_all('<?php echo "hi";') as $t) {
    var_dump($t);
}

// ---- line numbers count a multi-line comment as starting where it starts
$tokens = token_get_all("<?php\n/* a\nb */\nfunction f() {}");
foreach ($tokens as $t) {
    if (is_array($t)) {
        echo token_name($t[0]), ' L', $t[2], "\n";
    } else {
        echo "$t\n";
    }
}

// ---- PhpToken: properties, pos, is(), isIgnorable(), getTokenName(), __toString
$t = new PhpToken(300, 'function');
var_dump($t);
$t = new PhpToken(300, 'function', 10, 100);
var_dump($t);
var_dump($t->getTokenName(), $t->is(300), $t->is('function'), $t->is([1, 300]), (string) $t);

foreach (PhpToken::tokenize('<?php // c
function f() {}') as $tok) {
    printf("%-14s %-9s L%d pos%d\n", $tok->getTokenName(), $tok->isIgnorable() ? 'ignorable' : 'meaningful', $tok->line, $tok->pos);
}

// ---- TOKEN_PARSE retags keywords used as identifiers (zend_lex_tstring)
foreach (token_get_all('<?php X::class; X::continue; class X { const CONTINUE = 1; }', TOKEN_PARSE) as $t) {
    if (is_array($t)) {
        if ($t[0] !== T_WHITESPACE) {
            echo token_name($t[0]), ' ', $t[1], "\n";
        }
    } else {
        echo $t, "\n";
    }
}

// ---- TOKEN_PARSE raises ParseError, plain mode never throws
try {
    token_get_all('<?php invalid code;', TOKEN_PARSE);
} catch (ParseError $e) {
    echo get_class($e), ': ', $e->getMessage(), ' line ', $e->getLine(), "\n";
}
var_dump(count(token_get_all('<?php invalid code;')));

try {
    token_get_all('<?php var_dump(078);', TOKEN_PARSE);
} catch (ParseError $e) {
    echo $e->getMessage(), "\n";
}

// ---- subclass tokenization keeps the extra property
class MyPhpToken extends PhpToken {
    public int $extra = 123;
}
foreach (MyPhpToken::tokenize('<?php 1;') as $tok) {
    echo get_class($tok), ' ', $tok->extra, ' ', $tok->getTokenName(), "\n";
}

// ---- __halt_compiler's trailing data is one T_INLINE_HTML
foreach (token_get_all('<?php __halt_compiler(); xyz') as $t) {
    var_dump($t);
}
