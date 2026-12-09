<?php
function checked_shift_left(int $left, int $right): int {
    return $left << $right;
}

function checked_shift_right(int $left, int $right): int {
    return $left >> $right;
}

function checked_remainder(int $left, int $right): int {
    return $left % $right;
}

function checked_mixed_identical(int $left, float $right): bool {
    return $left === $right;
}

function checked_float_identical(float $left, float $right): bool {
    return $left === $right;
}

function checked_mixed_order(int $left, float $right): int {
    return $left <=> $right;
}

function checked_integer_order(int $left, int $right): int {
    return $left <=> $right;
}

$shiftLeft = 'checked_shift_left';
$shiftRight = 'checked_shift_right';
$remainder = 'checked_remainder';
$mixedEqual = 'checked_mixed_identical';
$floatEqual = 'checked_float_identical';
$mixedOrder = 'checked_mixed_order';
$intOrder = 'checked_integer_order';
for ($i = 0; $i < 320; ++$i) {
    $shiftLeft(-2, 1);
    $shiftRight(-2, 1);
    $remainder(9, 2);
    $mixedEqual(1, 1.0);
    $floatEqual(1.0, 1.0);
    $mixedOrder(1, 1.0);
    $intOrder(-1, 1);
}
var_dump($shiftLeft(1, 63), $shiftLeft(-3, 64), $shiftLeft(2, PHP_INT_MAX));
var_dump($shiftRight(-2, 64), $shiftRight(33, PHP_INT_MAX));
var_dump($remainder(PHP_INT_MIN, -1), $remainder(-17, 3), $remainder(17, -3));
var_dump($intOrder(PHP_INT_MIN, PHP_INT_MAX), $intOrder(1, -1), $intOrder(7, 7));
var_dump(checked_mixed_identical(1, 1.0));
var_dump(checked_float_identical(-0.0, 0.0), checked_float_identical(NAN, NAN));
var_dump(checked_mixed_order(PHP_INT_MAX, 9.223372036854776E+18), checked_mixed_order(2, NAN));
foreach ([$shiftLeft, $shiftRight] as $shift) {
    try {
        $shift(1, -1);
    } catch (ArithmeticError $error) {
        echo $error->getMessage(), "\n";
    }
}
try {
    $remainder(10, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
