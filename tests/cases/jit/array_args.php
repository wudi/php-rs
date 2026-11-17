<?php
// A compiled body can take an array parameter when every element is an int or
// every element is a string. The call is repeated enough times to enter the
// JIT, so a wrong element tag or a lost copy-on-write shows up here.
function sum_ints($a) {
    $s = 0;
    for ($i = 0; $i < 10; $i++) { $s += $a[$i]; }
    return $s;
}
function join_strings($a) {
    $s = "";
    for ($i = 0; $i < 3; $i++) { $s .= $a[$i]; }
    return $s;
}
function writes($a) {
    $a[0] = 99;
    return $a[0];
}
$ints = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
$strs = ["a", "b", "c"];
$n = 0;
for ($i = 0; $i < 30000; $i++) { $n += sum_ints($ints); }
var_dump($n);
for ($i = 0; $i < 30000; $i++) { $r = join_strings($strs); }
var_dump($r);
// a write inside the body must not reach the caller's array
for ($i = 0; $i < 30000; $i++) { $w = writes($ints); }
var_dump($w, $ints[0]);
// a mixed-element array is outside the compiled subset
$mixed = [1, "x", 2];
function count_mixed($a) { return count($a); }
for ($i = 0; $i < 30000; $i++) { $m = count_mixed($mixed); }
var_dump($m);
// an empty array has no element tag yet
function count_empty($a) { return count($a); }
for ($i = 0; $i < 30000; $i++) { $e = count_empty([]); }
var_dump($e);
