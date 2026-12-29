<?php
function transform($n, $shift, $factor, $mod) {
    $product = ($n *= $factor + 1);
    $n <<= $shift;
    $mask = ($n |= 9);
    $n ^= 5;
    $n &= 255;
    $n >>= 1;
    $n %= $mod;
    $sum = ($n += 3);
    return [$product, $mask, $sum, $n -= 1];
}
function buildText($text, $part, $flag) {
    $old = $text;
    $first = ($text .= $part);
    $text .= $flag;
    $text .= $text;
    $last = ($text .= $part . "!");
    return [$old, $first, $text, $last];
}
function framedUpdate(&$visits, $n, $part) {
    ++$visits;
    $s = 'n';
    $copy = ($s .= ($n <<= 1));
    return [$copy, $n, $s .= $part];
}
function aliasedUpdate(&$s, &$n) {
    $snapshot = ($s .= $n);
    $n *= 3;
    $s .= $s;
    return $snapshot;
}
class TextPart {
    function __toString(): string {
        echo "convert\n";
        return "value";
    }
}
$visits = 0;
for ($i = 0; $i < 150; ++$i) {
    $a = transform(-37, 3, 8, 11);
    $b = buildText("x\0", -123, true);
    $c = framedUpdate($visits, 5, false);
}
var_dump($a, $b, $c, $visits, buildText('', null, false));
var_dump(transform(PHP_INT_MAX, 1, 0, 17), transform(1, 65, 2, 3));
foreach ([[1, -1, 0, 1], [2, 3, 1, 0], [[], 0, 1, 1]] as $args) {
    try {
        transform(...$args);
    } catch (Throwable $e) {
        echo get_class($e), ':', $e->getMessage(), ':', $e->getTrace()[0]['function'], "\n";
    }
}
$s = "a";
$n = 14;
var_dump(aliasedUpdate($s, $n), $s, $n);
var_dump(buildText('v', new TextPart, true));
set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    throw new Exception('stopped');
});
try {
    framedUpdate($visits, 6, []);
} catch (Exception $e) {
    echo $e->getMessage(), ':', $visits, "\n";
}
restore_error_handler();
