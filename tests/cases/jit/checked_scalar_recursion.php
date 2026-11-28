<?php
function checked_recursive_fib(int $n): int {
    if ($n < 2) {
        return $n;
    }
    return checked_recursive_fib($n - 1) + checked_recursive_fib($n - 2);
}

function checked_recursive_sum(int $n, int $sum) {
    if ($n <= 0) {
        return $sum;
    }
    return checked_recursive_sum($n - 1, $sum + $n);
}

function checked_recursive_double($n, $value) {
    if ($n <= 0) {
        return $value;
    }
    return checked_recursive_double($n - 1, $value * 2);
}

$fib = 'checked_recursive_fib';
$sum = 'checked_recursive_sum';
$double = 'checked_recursive_double';
for ($i = 0; $i < 24; ++$i) {
    $fib(4);
    $sum(3, 0);
    $double(3, 1);
}
var_dump(checked_recursive_fib(20));
var_dump(checked_recursive_sum(700, 0));
var_dump(checked_recursive_double(65, 1));
