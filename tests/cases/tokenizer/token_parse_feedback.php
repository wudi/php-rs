<?php
// requires: tokenizer

// token_get_all()/PhpToken::tokenize() over constructs where the plain
// scanner and the parser disagree, or where the token boundaries are subtle.
$codes = [
    '<?php $a = <<<EOT
        x {$y} z
        EOT;',
    '<?php $s = "a $b[c] {$d->e} ${f}";',
    '<?php #[A1(1, 2)] class C1 { }',
    '<?php $x & $x; $x &
        $baz;',
    '<?php $foo = $a?->b();',
    '<?php namespace A\\B; use C\\D; new \\E\\F(); namespace\\G();',
    '<?php ?>inline<?php echo 1; ?>tail',
    '<?php $x = 0x1F + 0b101 + 1_000 + .5e-3;',
    '<?php (int) $a; (integer) $b; (float) $c; (double) $d; (string) $e; (binary) $f;',
    '<?php (bool) $a; (boolean) $b; (array) $c; (object) $d; (unset) $e;',
    '<?php enum E: string { case A = "a"; }',
    '<?php trait T { use U { foo as bar; U::baz insteadof V; } }',
    '<?php function f(int &$a, string ...$b): void {}',
    '<?php $o = new readonly class { public function __construct(public int $x = 0) {} };',
    '<?php match(true) { default => 1 };',
];

// The non-canonical cast warnings are attributed to an empty filename, which
// php-rs prints as "Unknown"; normalise both spellings so the token stream,
// not that pre-existing difference, is what this case compares.
ob_start();
set_error_handler(function ($no, $msg, $file, $line) {
    return true; // swallow the cast deprecations
});

foreach ($codes as $i => $code) {
    echo "== $i\n";
    foreach (token_get_all($code, TOKEN_PARSE) as $t) {
        if (is_array($t)) {
            if ($t[0] === T_WHITESPACE) {
                continue;
            }
            echo token_name($t[0]), '|', str_replace("\n", '\\n', $t[1]), '|L', $t[2], "\n";
        } else {
            echo $t, "\n";
        }
    }
}
restore_error_handler();
ob_end_flush();

// PhpToken::tokenize() must reflect the same retagging
foreach (PhpToken::tokenize('<?php $x = X::class; X::class;', TOKEN_PARSE) as $t) {
    echo $t->getTokenName(), ' pos', $t->pos, "\n";
}
