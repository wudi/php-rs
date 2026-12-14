<?php
function updateNumber($x, $y, $scale) {
    $x += $y;
    $x *= $scale;
    $x -= $y;
    return $x;
}
function scanNumber($a, $b) {
    if ($a < $b) return $a + $b;
    if ($a <= $b) return $a * $b;
    return $a - $b;
}
function compareNumbers($a, $b) {
    return ($a < $b) + 2 * ($a <= $b);
}
function wrapNumber($a, $b) {
    return updateNumber($a, $b, 1.5) + scanNumber($a, $b);
}
function updateRef(&$x, $d) {
    $x += $d;
    return $x;
}
function updateLocal($a, $b) {
    $a += $a;
    $a *= $b;
    return $a;
}
function numberBits($v) {
    return is_float($v) ? (is_nan($v) ? 'nan' : bin2hex(pack('E', $v))) : $v;
}
for ($i = 0; $i < 100; ++$i) {
    wrapNumber(8, 2);
    scanNumber(2, 8);
    updateLocal(3, 2);
    compareNumbers(2, 2);
    $x = 3;
    updateRef($x, 1);
}
foreach ([
    [0.0, -0.0], [-0.0, -0.0], [2.5, 3], [7, 1.25], [9.5, 9.5],
    [PHP_INT_MAX, 1], [PHP_INT_MIN, -1], [PHP_INT_MAX, 2], [-PHP_INT_MAX, 2], [PHP_INT_MAX, 0.5],
    [9007199254740993, 9007199254740992], [INF, -INF], [NAN, 1], [1, NAN],
    [true, false], [true, 2], [2.5, true], [false, -2], ['4', 1.25], [null, 2],
] as [$a, $b]) {
    var_dump(numberBits(wrapNumber($a, $b)), numberBits(updateNumber($a, $b, 3)),
        numberBits(updateLocal($a, $b)), compareNumbers($a, $b), numberBits(scanNumber($a, $b)));
}
$x = 5;
var_dump(updateRef($x, 0.5), $x);
try {
    updateNumber(7, 2, []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(wrapNumber(2.5, 4));
var_dump(updateNumber(2, 3, 4), updateLocal(-3, 2), compareNumbers(2, 3));

// An expression-valued update must retain both its local and its result.
function updateExpression($x, $y) {
    $first = ($x *= $y);
    return [$first, $x, ($x += $y), $x];
}
function stepNumber($n) {
    ++$n;
    $n--;
    return $n;
}
for ($i = 0; $i < 80; ++$i) {
    updateExpression(2, 3);
    stepNumber($i);
}
var_dump(updateExpression(2.25, 2), updateExpression(PHP_INT_MAX, 2));
var_dump(stepNumber(PHP_INT_MAX), stepNumber(2.5), stepNumber(9));

class NumericTarget {
    public int $number = 7;
}
$target = new NumericTarget;
try {
    updateRef($target->number, PHP_INT_MAX);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($target->number);
