<?php
declare(strict_types=1);
namespace LocalInputs;

function defaulted($str, $from, $len) {
    return substr($str ?? 'fallback', $from ?? 0, $len ?? 4);
}
function unsetInput($ready) {
    if ($ready) $value = 'a%00b';
    return rawurldecode($value ?? 'x%2By');
}
function converted($text, $offset) {
    return substr((string) $text, (int) $offset);
}
function formatPrice($num, $places, $point, $separator) {
    return number_format((float) $num, $places, $point, $separator);
}
function formatExact($num, $places) {
    return number_format($num, $places);
}
function fromRef(&$s) {
    return strtoupper($s ?? 'default');
}
function withSideEffect($s) {
    return substr($s ?? 'abc', $s = 1);
}
function matchResult($s) {
    preg_match('/(.)/', $s ?? 'abc', $matches);
    return $matches;
}
for ($i = 0; $i < 100; ++$i) {
    defaulted('hello', 1, 3);
    unsetInput(true);
    converted('hello', 1);
    formatPrice(123.5, 2, '.', ',');
    formatExact(123, 2);
    $s = 'abc';
    fromRef($s);
    withSideEffect($s);
    matchResult($s);
}
var_dump(defaulted(null, null, null), defaulted('0', 0, 0), defaulted("a\0bc", -3, 1));
var_dump(unsetInput(false), converted(1234, '1'));
$s = null;
var_dump(fromRef($s), $s);
var_dump(withSideEffect(null), matchResult(null));
foreach ([0, -0.0, -1234.75, PHP_INT_MIN, PHP_INT_MAX, 4503599627370496.0, INF, -INF, NAN] as $n) {
    var_dump(formatPrice($n, 2, null, null), formatExact($n, -2));
}
var_dump(formatPrice(1234.25, 2, "::", "\0"));
var_dump(number_format(num: 1234.5, thousands_separator: '', decimals: 2));
var_dump(number_format(...[1234, 2, null, '-']));
foreach (['12.5', null, true, []] as $bad) {
    try { formatExact($bad, 1); } catch (\TypeError $e) { echo $e->getMessage(), "\n"; }
}
class PrintableInput {
    public function __toString(): string { echo "cast\n"; return 'hello'; }
}
var_dump(converted(new PrintableInput, 1));

namespace OverriddenInputs;
function number_format($value) { return $value + 7; }
function localCall($value) { return number_format((int) $value); }
for ($i = 0; $i < 100; ++$i) localCall($i);
var_dump(localCall(35));
