<?php
// requires: mbstring
declare(strict_types=1);

function utf8Queries(string $value, string $encoding): array {
    return [
        mb_check_encoding($value), mb_check_encoding($value, $encoding),
        mb_strlen($value), mb_strlen($value, $encoding),
    ];
}

mb_internal_encoding('UTF-8');
foreach (["é\0中", '', "\xff", "a\xc3", "a\xf0\x9f\x8d\x8b"] as $text) {
    for ($i = 0; $i < 80; ++$i) {
        $result = utf8Queries($text, 'UTF-8');
    }
    var_dump($result, utf8Queries($text, '8bit'));
}
try {
    utf8Queries('abc', 'bad-encoding');
} catch (ValueError $error) {
    echo $error->getMessage(), "\n";
}
