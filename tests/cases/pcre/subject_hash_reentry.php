<?php
declare(strict_types=1);

function scanBinary(string $s): void {
    $positions = [];
    $after = preg_replace_callback('~([ab])\x00~', static function ($m) use (&$positions) {
        $positions[] = $m[1];
        // Reenter the same pattern with a different subject and flags.
        preg_match('~([ab])\x00~', "b\0", $nested);
        return $nested[1] . $m[1][0];
    }, $s, -1, $count, PREG_OFFSET_CAPTURE);
    preg_match_all('~[ab]\x00~', $s, $all, PREG_SET_ORDER | PREG_OFFSET_CAPTURE);
    var_dump($positions, $count, $all, bin2hex($after), preg_last_error());
}

foreach ([24, 25, 64, 128, 129] as $len) {
    $s = str_repeat('.', $len);
    $s[9] = $s[14] = "\0";
    $s[8] = $s[13] = 'a';
    $original = $s;
    scanBinary($s);
    $s[13] = 'b';
    scanBinary($s);
    $s[8] = $s[13] = 'c';
    scanBinary($s);
    scanBinary($original);
}

$s = str_repeat('u', 40);
foreach ([0, 1, 0] as $offset) {
    var_dump(preg_match('~^u+~', $s, $m, PREG_OFFSET_CAPTURE, $offset), $m);
}
$s[20] = "\xff";
var_dump(preg_replace_callback('~u~u', 'strval', $s), preg_last_error());
$s[20] = 'u';
var_dump(preg_replace('~u+~u', 'ok', $s), preg_last_error());

// Cached runs, full scratch storage and fallback all preserve byte offsets.
$convert = static fn(array $m): string => strtoupper($m[0]);
foreach ([0, 1, 4, 5, 8, 9] as $n) {
    $text = str_repeat('.', 64 - 2 * $n) . str_repeat("-a", $n);
    for ($i = 0; $i < 3; ++$i) {
        $converted = preg_replace_callback('~a~', $convert, $text);
        $literal = preg_replace('~a~', '!', $text);
    }
    var_dump($converted, $literal);
}
$wide = str_repeat('.', 300) . 'a';
var_dump(substr(preg_replace('~a~', 'end', $wide), -4));
