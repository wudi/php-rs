<?php
// Native string words must preserve binary data through helper reads and exits.
function string_words(array $row): int {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
    if (str_starts_with($a, "\0") && str_ends_with($b, "\xff")) {
        if (str_contains($c, "\0") && $d === '0' && !$d && $e !== '') {
            return strlen($e) + ord('Z');
        }
    }
    return strlen($a);
}
$row = ['a' => "\0a", 'b' => "b\xff", 'c' => "c\0d", 'd' => '0', 'e' => 'retained'];
for ($i = 0; $i < 80; $i++) {
    $result = string_words($row);
}
var_dump($result, $row);
// Keep several string CVs alive at an OSR exit; reassignment must not copy bytes
// from native words as if they were Rust container addresses.
$a = $b = $c = $d = $e = '';
for ($i = 0; $i < 90; $i++) {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
}
var_dump(bin2hex($a), bin2hex($b), bin2hex($c), $d, $e);
// A shared string owner survives a later interpreted mutation of the source.
$held = $e;
$row['e'] = 'changed';
$e[0] = 'R';
var_dump($held, $e, $row['e']);

function string_parameter(string $text): int {
    if (!$text) { return 0; }
    if (str_contains($text, "\0")) { return strlen($text); }
    return strcmp($text, 'prefix');
}
$sum = 0;
foreach (['', '0', "\0x", "prefix\xff"] as $text) {
    for ($i = 0; $i < 80; $i++) {
        $sum += string_parameter($text);
    }
}
var_dump($sum);
// A non-single-byte ord argument must materialize every live string CV before
// the interpreter emits its deprecation and continues the original call.
function string_deopt(array $row): int {
    $a = $row['a'];
    $b = $row['b'];
    $c = $row['c'];
    $d = $row['d'];
    $e = $row['e'];
    $first = ord($e);
    return $first + strlen($a) + strlen($b) + strlen($c) + strlen($d);
}
$row['e'] = 'Z';
for ($i = 0; $i < 80; $i++) { $result = string_deopt($row); }
var_dump($result);
$row['e'] = 'long';
var_dump(string_deopt($row));
