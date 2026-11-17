<?php
// A call to one of the builtins with a native lowering runs inline; the rest
// stay calls and leave the function to the interpreter. strlen/count on an
// argument that is not a string/array, abs(PHP_INT_MIN) and an array_sum that
// overflows are outside the subset, so they deoptimise. A lowering may also
// return a float or a string, which the compiled body keeps in a slot just as
// the interpreter keeps it in a zval.

function lens($n) {
    $s = "abcdef";
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += strlen($s); }
    return $t;
}
function aggs($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i; }
    return count($a) + sizeof($a) + array_sum($a);
}
function picks($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) {
        $t += max($i, $n - $i) + min($i, 5) + abs(-$i) + intval(7);
    }
    return $t;
}
function preds($n) {
    $s = "abc";
    $a = [1, 2];
    return is_int($n) + 2 * is_string($s) + 4 * is_array($a) + 8 * is_float($n)
        + 16 * is_bool($n) + 32 * is_integer($n) + 64 * is_double($n)
        + 128 * is_long($n);
}
function abs_min() { return abs(PHP_INT_MIN); }
function sum_over() { return array_sum([PHP_INT_MAX, 1]); }
function sum_lit() { return array_sum([1, 2, 3]); }
function count_lit() { return count([4, 5, 6]); }
function lens_lit() { return strlen("hello"); }
function str_arg($n) {
    $s = "x";
    $t = 0;
    for ($i = 0; $i < $n; $i++) {
        $t += strlen($s);
        $s .= "y";
    }
    return $t;
}
function not_a_builtin($n) {
    $s = "abc";
    if (is_array($s)) { return 1; }
    return strlen($s) + $n;
}
// sqrt/floor/ceil return floats, str_repeat/strtolower/strtoupper strings:
// both tags are representable, so these stay native
function froot($n) {
    $x = 1.5;
    for ($i = 0; $i < $n; $i++) { $x = sqrt($i); }
    return $x;
}
function ffloor($n) {
    $x = 1.5;
    for ($i = 0; $i < $n; $i++) { $x = floor($i); }
    return $x;
}
function fceil($n) {
    $x = 1.5;
    for ($i = 0; $i < $n; $i++) { $x = ceil($i); }
    return $x;
}
function rep($n) {
    $s = "ab";
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += strlen(str_repeat($s, 3)); }
    return $t;
}
function repstr($n) { return str_repeat("ab", $n); }
function cases($n) {
    $s = "AbC";
    $a = "";
    $b = "";
    for ($i = 0; $i < $n; $i++) { $a = strtolower($s); $b = strtoupper($s); }
    return $a . $b;
}
function idiv($a, $b) { return intdiv($a, $b); }
// a negative repeat count and a zero divisor are the interpreter's errors
function repneg($n) { return str_repeat("x", $n); }

var_dump(lens(100));
var_dump(aggs(100));
var_dump(picks(100));
var_dump(preds(5));
var_dump(abs_min());
var_dump(sum_over());
var_dump(sum_lit());
var_dump(count_lit());
var_dump(lens_lit());
var_dump(str_arg(30));
var_dump(not_a_builtin(3));
var_dump(froot(5));
var_dump(ffloor(5));
var_dump(fceil(5));
var_dump(rep(10));
var_dump(cases(3));
var_dump(idiv(7, 2));
var_dump(idiv(-7, 2));
var_dump(strlen(repstr(1000)));
try {
    var_dump(idiv(1, 0));
} catch (DivisionByZeroError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    var_dump(repneg(-1));
} catch (ValueError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    var_dump(idiv(PHP_INT_MIN, -1));
} catch (ArithmeticError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
