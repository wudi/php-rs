<?php
// Float slots hold the double's bit pattern; an operand that is a float makes
// the arithmetic, the comparison and the increment use float instructions.

function mix($a) { return $a + 2.5; }                 // int + float
function scale($x) { return $x * 2.5; }
function third($x) { return $x / 3.0; }
function idiv($a, $b) { return $a / $b; }             // int / int: an inexact
function sumsq($n) {                                  // quotient is a float
    $s = 0.0;
    for ($i = 1; $i <= $n; $i++) {
        $s += $i * $i;
    }
    return $s;
}
function accumulate($n) {
    $s = 1;
    for ($i = 0; $i < $n; $i++) {
        $s += 0.5;
        $s -= 0.25;
    }
    return $s;
}
function incs($n) {
    $x = $n + 0.5;
    $x++;
    $x++;
    $y = $x--;
    return $x * 10 + $y;
}
function fcmp($a, $b) {
    $x = $a + 0.5;
    $y = $b * 1.0;
    $r = 0;
    if ($x < $y) $r += 1;
    if ($x <= $y) $r += 2;
    if ($x > $y) $r += 4;
    if ($x >= $y) $r += 8;
    if ($x == $y) $r += 16;
    if ($x != $y) $r += 32;
    return $r;
}
function ident($a, $b) {
    $x = $a + 0.5;
    $y = $b + 0.5;
    $r = 0;
    if ($x === $y) $r += 1;
    if ($x !== $y) $r += 2;
    if ($x === $b) $r += 4;
    if ($x === true) $r += 8;
    return $r;
}
function ship($a, $b) {
    $x = $a + 0.5;
    $y = $b + 0.5;
    return ($x <=> $y) * 10 + ($y <=> $x);
}
function truthy_float($x) {
    $f = $x + 0.5;
    return $f ? 1 : 0;
}
function zero_float($x) {
    $f = $x * 0.0;
    return $f ? 1 : 0;
}
function not_float($x) {
    $f = $x - 1;
    return !$f;
}
function cast_bool($n) {
    $f = $n + 0.5;
    return (bool)$f;
}
function elvis($x) {
    $f = $x * 1.0;
    return $f ?: 7;
}
function elvis_zero($n) {
    $f = $n - 1.0;
    return $f ?: 7;
}
function bool_vs_float($a) {
    $x = $a + 0.5;
    $t = $a > 0;
    $r = 0;
    if ($t == $x) $r += 1;                 // a bool operand compares truthiness
    if ($t == 2) $r += 2;
    if ($x == 1) $r += 4;
    return $r;
}
function half($x) { return $x / 2.0; }
function apply_half($x) { return half($x) + 1.0; }    // a float-returning callee
function huge($x) { return $x * 1e308; }

var_dump(mix(1), scale(2), third(1));
var_dump(idiv(7, 2), idiv(6, 2));
var_dump(sumsq(4), accumulate(3), incs(1));
var_dump(fcmp(1, 2), fcmp(2, 1), fcmp(2, 2));
var_dump(ident(2, 2), ident(2, 3), ident(0, -1));
var_dump(ship(1, 2), ship(2, 1), ship(2, 2));
var_dump(truthy_float(1), zero_float(1), not_float(1), not_float(2), cast_bool(1));
var_dump(elvis(1), elvis_zero(1), elvis_zero(2));
var_dump(bool_vs_float(2), bool_vs_float(0), bool_vs_float(-3));
var_dump(half(5), apply_half(5));

// an overflowing float op is INF, not an error
var_dump(huge(10));

// INF - INF is a NaN: unordered, so `<=>` puts it last and every ordered
// comparison is false
function nan_shapes($x) {
    $i = $x * 1e308;
    $n = $i - $i;
    $r = 0;
    if ($n == $n) $r += 1;
    if ($n != $n) $r += 2;
    if ($n < 1) $r += 4;
    $r += ($n <=> 1) * 10;
    $r += (1 <=> $n) * 100;
    return $r;
}
var_dump(nan_shapes(10));

// a NaN in a boolean context warns in PHP, so native code deoptimises and the
// interpreter reproduces the warning
function nan_if($x) {
    $i = $x * 1e308;
    $n = $i - $i;
    if ($n) return 1;
    return 0;
}
var_dump(nan_if(10));

// (int) truncates toward zero; abs keeps a float's floatness
function trunc($x, $n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += (int)($x + $i * 0.5); }
    return $t;
}
function trunc_neg($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += (int)($x - $i); }
    return $t;
}
function absf($x, $n) {
    $t = 0.0;
    for ($i = 0; $i < $n; $i++) { $t += abs($x - $i * 0.25); }
    return $t;
}
function absi($x) { return abs($x); }
var_dump(trunc(1.75, 5), trunc_neg(2.9), absf(-3.5, 6));
var_dump(absi(-4.5), absi(-4), absi(4));

// a float outside the int range makes PHP warn and its value is platform
// defined: the cast deoptimises and the interpreter does both
function wide($x) {
    $t = 0;
    for ($i = 0; $i < 2; $i++) { $t += (int)$x; }
    return $t;
}
var_dump(wide(1.5));
var_dump(wide(1e30));

// round/fmod/intval run natively over int and float arguments
function rounded($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += (int) round($i * 0.5 + 1.25); }
    return $t;
}
function modded($n) {
    $t = 0.0;
    for ($i = 1; $i <= $n; $i++) { $t += fmod($i * 7.5, 4.0); }
    return $t;
}
function intvals($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t += intval($i * 1.75) + intval($i); }
    return $t;
}
var_dump(rounded(5), modded(4), intvals(4));
var_dump(round(2.5), round(-2.5), round(3), fmod(17.5, 4.0), fmod(7, 2));
var_dump(intval(3.99), intval(-3.99), intval(7), intval(1.0e30));

// fmod by zero warns, so the site deoptimises and the interpreter reports it
function modzero($n) {
    $t = 0.0;
    for ($i = 0; $i < $n; $i++) { $t += fmod($i + 1.0, 0.0); }
    return $t;
}
var_dump(modzero(1));
