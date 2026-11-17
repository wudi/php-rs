<?php
// A store makes its container an array, and a compound store reads the
// element it updates. A missing key deoptimises so the interpreter prints the
// same warning as Zend; the replay starts the whole call over.
function fill($n) {
    for ($i = 0; $i < $n; $i++) { $x[$i] = $i * 2; }
    return $x[$n - 1];
}
function empty_literal($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i * 2; }
    $s = 0;
    foreach ($a as $v) { $s += $v; }
    return $s;
}
function by_key($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a["k$i"] = $i; }
    return $a["k0"] + $a["k1"];
}
function compound($n) {
    $a = [];
    $a[0] = 10;
    for ($i = 1; $i < $n; $i++) { $a[0] += $i; }
    return $a[0];
}
function string_keys($n) {
    $a = [];
    $a["x"] = 1;
    for ($i = 0; $i < $n; $i++) { $a["x"] *= 2; }
    return $a["x"];
}
function compound_string($n) {
    $a = ["p" => "a"];
    for ($i = 0; $i < $n; $i++) { $a["p"] .= "b"; }
    return $a["p"];
}
function warn_then_replay($n) {
    $a[0] = 0;
    for ($i = 0; $i < $n; $i++) { $a[$i] += $i; }
    return $a[$n - 1];
}

var_dump(fill(5), empty_literal(5), by_key(5));
var_dump(compound(5), string_keys(4), compound_string(3));
var_dump(warn_then_replay(3));
