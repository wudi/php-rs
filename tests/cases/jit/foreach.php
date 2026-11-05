<?php
// foreach over a local int array runs as a compiled cursor walk, keyed or not.
// A non-int element, a string key or a write to the array inside the loop
// leaves the function to the interpreter, so those stay here too.

function sum($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i; }
    $s = 0;
    foreach ($a as $v) { $s += $v; }
    return $s;
}
function empty_arr() {
    $a = [];
    $s = 0;
    foreach ($a as $v) { $s += 1; }
    return $s;
}
function nested($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) {
        $a = [$i, $i + 1, $i + 2];
        foreach ($a as $x) {
            foreach ($a as $y) { $t += $x * $y; }
        }
    }
    return $t;
}
function brk() {
    $a = [1, 2, 3, 4, 5, 6, 7, 8];
    $s = 0;
    foreach ($a as $v) {
        if ($v == 5) { break; }
        if ($v == 2) { continue; }
        $s += $v;
    }
    return $s;
}
function alias_ev() {
    $a = [1, 2, 3];
    $b = $a;
    $s = 0;
    foreach ($a as $v) { $s += $v; }
    $b[] = 4;
    foreach ($b as $v) { $s += $v * 10; }
    return $s;
}
function lit() {
    $s = 0;
    foreach ([4, 5, 6] as $v) { $s += $v; }
    return $s;
}

function keyed_lit() {
    $s = 0;
    foreach ([7 => 1, 8 => 2, 9 => 3] as $k => $v) { $s += $k * $v; }
    return $s;
}
function keysum($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[$i * 2] = $i; }
    $s = 0;
    foreach ($a as $k => $v) { $s += $k + $v; }
    return $s;
}
function strs() {
    $a = ["a" => 1, "b" => 2];
    $s = 0;
    foreach ($a as $v) { $s += $v; }
    return $s;
}
function mixed() {
    $a = [1, "x"];
    $s = 0;
    foreach ($a as $v) { $s += 1; }
    return $s;
}
function modify() {
    $a = [1, 2, 3];
    foreach ($a as $v) { $a[] = $v; }
    return count($a);
}

var_dump(sum(1000));
var_dump(empty_arr());
var_dump(nested(50));
var_dump(brk());
var_dump(alias_ev());
var_dump(lit());
var_dump(keyed_lit());
var_dump(keysum(100));
var_dump(strs());
var_dump(mixed());
var_dump(modify());
