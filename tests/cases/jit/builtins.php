<?php
// A call to one of the builtins with a native lowering runs inline; the rest
// stay calls and leave the function to the interpreter. strlen/count on an
// argument that is not a string/array, abs(PHP_INT_MIN) and an array_sum that
// overflows are outside the subset, so they deoptimise.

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
