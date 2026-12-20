<?php
function square_int(int $x): int {
    return $x * $x;
}
function square_any($x) {
    return $x * $x;
}
function double_any($x) {
    return $x + $x;
}

var_dump(square_int(12), square_any(12), double_any(12));
var_dump(square_any(2.5), square_any('3'), square_any(true));

$value = 7;
$alias =& $value;
var_dump(square_int($value), $alias);
var_dump(square_any(PHP_INT_MAX));
