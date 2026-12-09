<?php
function math_abs_int(int $value): int|float {
    return abs($value);
}

function math_div(int $left, int $right): int {
    return intdiv($left, $right);
}

function math_sqrt(float $value): float {
    return sqrt($value);
}

function math_round(float $value, bool $up): float {
    if ($up) {
        return ceil($value);
    }
    return floor($value);
}

function math_extreme(int $left, int $right, bool $minimum): int {
    if ($minimum) {
        return min($left, $right);
    }
    return max($left, $right);
}

function math_abs_float(float $value): float {
    return abs($value);
}

function math_class(float $value): int {
    if (is_nan($value)) {
        return 1;
    }
    if (is_infinite($value)) {
        return 2;
    }
    return is_finite($value) ? 3 : 4;
}

function math_int_finite(int $value): bool {
    return is_finite($value);
}

$absInt = 'math_abs_int';
$divide = 'math_div';
$sqrt = 'math_sqrt';
$round = 'math_round';
$extreme = 'math_extreme';
$absFloat = 'math_abs_float';
$classify = 'math_class';
$intFinite = 'math_int_finite';
for ($i = 0; $i < 320; ++$i) {
    $absInt(-3);
    $divide(-7, 3);
    $sqrt(4.0);
    $round(1.25, true);
    $extreme(2, 3, true);
    $absFloat(-1.25);
    $classify(1.0);
    $intFinite(7);
}

var_dump($absInt(PHP_INT_MIN), $divide(-7, 3), $intFinite(PHP_INT_MAX));
foreach ([[1, 0], [PHP_INT_MIN, -1]] as [$left, $right]) {
    try {
        $divide($left, $right);
    } catch (ArithmeticError $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
}

$nan = unpack('E', hex2bin('fff800000000002a'))[1];
$subnormal = unpack('E', hex2bin('0000000000000001'))[1];
var_dump($classify($nan), $classify(-INF), $classify($subnormal), $classify(-0.0));
var_dump(is_nan($sqrt(-1.0)), is_nan($round($nan, false)));
var_dump($round(-0.125, false), $round(1.25, true));
var_dump($extreme(PHP_INT_MIN, PHP_INT_MAX, true), $extreme(PHP_INT_MIN, PHP_INT_MAX, false));
foreach ([$sqrt(-0.0), $round(-0.125, true), $absFloat(-0.0), $absFloat($nan)] as $value) {
    echo bin2hex(pack('E', $value)), "\n";
}
