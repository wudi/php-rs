<?php
// A compiled body is specialized on the tags of the arguments it is called
// with, so the same function can hold a string in one variant and an int in
// another. A param slot is whatever the caller passed: `.=` on a string param
// appends to the body's own copy, never to the caller's value.

function slen($s) {
    $n = 0;
    for ($i = 0; $i < 5; $i++) { $n = strlen($s); }
    return $n;
}
function same($s) { return $s; }
function pick($b) { return $b ? 10 : 20; }
function mix($a, $b) { return $b ? $a + 1 : $a - 1; }
function shout($s) { return strtoupper($s) . "!"; }
function append($s) { $s .= "!"; return $s; }
function own($s) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t = strlen($s); $s .= "y"; }
    return $t;
}
function ffloor($x) {
    $y = 0.0;
    for ($i = 0; $i < 3; $i++) { $y = floor($x); }
    return $y;
}

var_dump(slen("hello"));
var_dump(slen("hi"));
var_dump(pick(true));
var_dump(pick(false));
var_dump(mix(5, true));
var_dump(mix(5, false));
var_dump(shout("ab"));
var_dump(same("x"));
var_dump(same(9));
var_dump(same(true));
$v = "shared";
var_dump(append($v));
var_dump($v);
var_dump(own("a"));
var_dump(ffloor(2.7));
var_dump(ffloor(-2.7));
var_dump(ffloor(4));
