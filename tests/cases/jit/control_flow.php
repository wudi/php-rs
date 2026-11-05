<?php
// Loop and branch shapes the JIT lowers, including short-circuit operators
// used as values (their fall-through must keep the operand, not the bool) and
// a loop that falls off the end into the implicit null return.

function p3($a, $b, $c) {
    if ($a && $b) { return $c; }
    if ($a || $b) { return $a + $c; }
    $x = $a ? $b : $c;
    $y = $a ?? $b;
    return $x + $y;
}
function unused_param($a, $b) { return $a; }
function noargs() { return 7; }
function falls_off($n) {
    if ($n > 0) { return 1; }
    return;
}
function loops($n) {
    $s = 0;
    $i = 0;
    while ($i < $n) {
        if ($i % 5 == 0) { $i++; continue; }
        if ($i > 20) { break; }
        $s += $i;
        $i++;
    }
    $j = 0;
    do {
        $s -= $j;
        $j++;
    } while ($j < 3);
    return $s;
}
function nested_loops($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) {
        for ($j = $i; $j < $n; $j++) { $t += $i * $j; }
    }
    return $t;
}
function countdown($n) {
    $c = 0;
    for (; $n > 0; $n--) { $c += $n & 1; }
    return $c;
}

echo p3(1, 2, 3), unused_param(4, 5), noargs(), "\n";
var_dump(p3(0, 0, 3));
var_dump(p3(0, 2, 3));
var_dump(falls_off(1));
var_dump(falls_off(0));
var_dump(loops(30));
var_dump(loops(0));
var_dump(nested_loops(5));
var_dump(countdown(1000));
