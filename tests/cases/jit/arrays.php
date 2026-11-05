<?php
// Local arrays with int elements: a slot holds a pointer to an Rc<ZArray> the
// call's arena owns, an element read is an int, and a write separates a shared
// array first, as Zend's SEPARATE_ARRAY does.

function helper($x) { return $x * 2; }

function sum_squares($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i * $i; }
    $s = 0;
    for ($j = 0; $j < $n; $j++) { $s += $a[$j]; }
    return $s;
}
function literal($n) {
    $a = [1, 2, 3];
    $a[] = $n;
    return $a[0] + $a[3] + $a[1];
}
function holey($n) {
    $a = [3 => 1];
    $a[] = $n;
    return $a[3] + $a[4];
}
function keyed($n) {
    $a = [];
    $a[$n % 4] = $n;
    $a[1] = $a[1] + 1;
    return $a[0] + $a[1] + $a[2] + $a[3];
}
function overwrite($n) {
    $a = [];
    $a[$n] = 1;
    $a[$n] = 2;
    $a[$n] = $a[$n] + 3;
    return $a[$n];
}
function negative($n) {
    $a = [];
    $a[-1] = $n;
    $a[0] = 2;
    return $a[-1] + $a[0];
}
function boolkeys($n) {
    $a = [];
    $a[true] = $n;
    $a[false] = 1;
    return $a[1] + $a[0];
}

// a copy is a separate array once either side is written
function alias_one($n) {
    $a = [];
    $a[] = $n;
    $b = $a;
    $b[0] = 7;
    return $a[0] * 10 + $b[0];
}
function alias_three($n) {
    $a = [];
    $a[] = $n;
    $b = $a;
    $c = $b;
    $c[] = 5;
    return $a[0] * 100 + $b[0] * 10 + $c[1];
}
function alias_append($n) {
    $a = [1, 2];
    $b = $a;
    $b[] = $n;
    return $a[0] + $a[1] + $b[2];
}
function selfref($n) {
    $a = [];
    $a[] = $n;
    $a[] = $a[0] * 2;
    return $a[1];
}
function call_fill($n) {
    $a = [];
    $a[] = helper($n);
    $a[] = helper($a[0]);
    return $a[0] + $a[1];
}

// a key read that is missing deoptimises: the interpreter replays it and warns
function missing($n) {
    $a = [];
    $a[] = $n;
    return $a[3];
}

// outside the subset (string keys, float elements, count/foreach): the whole
// function stays in the interpreter, and must still be right
function strkeys($n) {
    $a = [];
    $a["k"] = $n;
    $a["j"] = $a["k"] + 1;
    return $a["j"];
}
function floats($n) {
    $a = [];
    $a[] = $n + 0.5;
    $a[] = $n;
    return $a[0] + $a[1];
}
function counted($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i; }
    $s = 0;
    foreach ($a as $v) { $s += $v; }
    return $s + count($a);
}

var_dump(sum_squares(6), literal(9), holey(4), keyed(10), keyed(3));
var_dump(overwrite(5), negative(6), boolkeys(8));
var_dump(alias_one(4), alias_three(2), alias_append(9), selfref(5), call_fill(7));
var_dump(missing(1));
var_dump(strkeys(3), floats(2), counted(10));
