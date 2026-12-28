<?php
declare(strict_types=1);

function sampleByte($text, $divisor): int {
    return intdiv(ord($text), $divisor);
}
function quotient($a, $b) { return intdiv($a, $b); }
function edges($text): array {
    return [trim($text, "\0"), ltrim($text, "x"), rtrim($text, "\xff")];
}

for ($i = 1; $i <= 256; ++$i) {
    $value = sampleByte(chr($i & 255), -3);
    $result = quotient(-$i, 7);
    $trimmed = edges("a\0b");
}
var_dump($value, $result, $trimmed, sampleByte("\xff", -2));
foreach ([[PHP_INT_MIN, -1], [PHP_INT_MIN, 2], [5, 0], [5, -1], ['7', 1]] as [$a, $b]) {
    try { var_dump(quotient($a, $b)); }
    catch (Throwable $e) { echo $e::class, "\n"; }
}
set_error_handler(function ($level, $message) {
    echo $level, " ", $message, "\n";
    return true;
});
try {
    foreach (['', 'ab', "\0", 1] as $text) {
        try { var_dump(sampleByte($text, 1)); }
        catch (TypeError $e) { echo $e::class, "\n"; }
    }
} finally {
    restore_error_handler();
}
foreach (['', "\0", "x\0x", "\0x\0", "xxa\xff\xff", "\xff"] as $text) {
    var_dump(array_map('bin2hex', edges($text)));
}
$source = str_repeat('ab', 128);
$alias =& $source;
$copy = edges($alias);
$source[0] = 'x';
var_dump($copy[0][0], $copy[1] === $copy[2], edges($source)[1][0]);
try { edges([]); }
catch (TypeError $e) { echo $e::class, "\n"; }
