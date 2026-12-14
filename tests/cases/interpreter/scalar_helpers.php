<?php
function checked_inline_add(int $left, int $right) {
    return $left + $right;
}

function checked_inline_wrapper(int $left, int $right) {
    $value = 0;
    for ($i = 0; $i < 1; ++$i) {
        $value = checked_inline_add($left, $right);
    }
    return $value + 3;
}

function checked_inline_square(int $value) {
    return $value * $value;
}

function checked_helper_loop(int $limit): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $limit; ++$i) {
        $square = checked_inline_square($i);
        $sum += $square;
    }
    return $sum;
}

var_dump(checked_inline_wrapper(7, 3));
var_dump(checked_inline_wrapper(PHP_INT_MAX, 1));
var_dump(checked_helper_loop(100));
