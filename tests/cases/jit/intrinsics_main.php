<?php
// Pure internal calls lower into native code instead of leaving the body:
// `hrtime(true)`, `strlen`, `count`/`sizeof` and `intdiv`/`abs` on the shapes
// their helpers are written for. Anything else (a non-int divisor, an object
// to count, a float `abs`) deoptimises to the interpreter, so the output and
// diagnostics still come from the reference path.

function throwing($n) {
    try {
        var_dump(intdiv($n, 0));
    } catch (DivisionByZeroError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
    try {
        var_dump(intdiv(PHP_INT_MIN, -1));
    } catch (ArithmeticError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
    // abs(PHP_INT_MIN) widens to a float
    var_dump(abs(PHP_INT_MIN));
    return $n;
}

$t = hrtime(true);
$sum = 0;
$text = "abcdef";
$items = [1, 2, 3, 4, 5];
for ($i = 0; $i < 100000; $i++) {
    $sum += strlen($text) + count($items) + sizeof($items) + intdiv($i, 7) + abs(-$i);
}
var_dump($sum);
var_dump(is_int($t), hrtime(true) >= $t);
var_dump(strlen("hello"), strlen(""), strlen("x" . "y"));
var_dump(count([1, 2, 3]), count([]), sizeof([1 => 'a', 'k' => 'b']));
var_dump(intdiv(7, 2), intdiv(-7, 2), abs(-5), abs(5));
var_dump(throwing(1));
