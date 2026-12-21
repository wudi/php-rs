<?php
function square_int(int $x): int {
    return $x * $x;
}
function square_any($x) {
    return $x * $x;
}
function choose_int(int $x): int {
    return $x < 4 ? $x + 1 : $x - 1;
}
function choose_le(int $x): int {
    return $x <= 4 ? $x + 1 : $x - 1;
}
function choose_any($x) {
    return $x <= PHP_INT_MAX ? $x + 1 : $x - 1;
}

var_dump(square_int(11 & 7), square_any(11 & 7), choose_int(11 & 7));
var_dump(choose_le(4), choose_le(5), choose_any(PHP_INT_MAX));
var_dump(square_int(5 + 2), square_int(9 - 2), square_int(3 * 2));

$value = 11;
$alias =& $value;
var_dump(square_int($value & 7), square_any($alias & 7));

var_dump(square_any('11' & '7'));
var_dump(square_any(PHP_INT_MAX + 1));
