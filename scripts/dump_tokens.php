<?php
// Reference token dump in the same format as `php-rs --tokens`:
//   line <TAB> token name <TAB> escaped text
// usage: dump_tokens.php <file>             -> stdout
//        dump_tokens.php --batch <outdir> <file>...   -> <outdir>/<basename(file)>.ref
function dump(string $path): string {
    $out = '';
    foreach (PhpToken::tokenize(file_get_contents($path)) as $t) {
        $text = '';
        foreach (str_split($t->text) as $c) {
            $o = ord($c);
            $text .= match (true) {
                $c === "\n" => '\n',
                $c === "\r" => '\r',
                $c === "\t" => '\t',
                $c === '\\' => '\\\\',
                $o >= 0x20 && $o <= 0x7e => $c,
                default => sprintf('\x%02x', $o),
            };
        }
        $out .= $t->line . "\t" . $t->getTokenName() . "\t" . $text . "\n";
    }
    return $out;
}
if (($argv[1] ?? '') === '--batch') {
    $dir = $argv[2];
    foreach (array_slice($argv, 3) as $f) {
        file_put_contents("$dir/" . basename($f) . '.ref', dump($f));
    }
} else {
    echo dump($argv[1]);
}
