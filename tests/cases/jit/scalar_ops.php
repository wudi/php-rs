<?php
// The JIT compiles these pure scalar functions; every operator that can leave
// the integer subset (division, modulo, shifts, overflow, comparisons that
// produce bools, casts) must match the interpreter, which handles the deopts.

function sumloop($n) {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        $s += $i;
        if ($s > 100) { $s = 0; }
    }
    return $s;
}
function clamp($x, $y) {
    if ($x > $y) { return $x - $y; }
    return $y - $x;
}
function mixed($a, $b) {
    $r = 0;
    $r += $a & $b;
    $r += $a | $b;
    $r += $a ^ $b;
    $r += ~$a;
    $r += $a << 2;
    $r += $a >> 1;
    $r += $a % 3;
    $r += $a <=> $b;
    $r += ($a === $b) ? 100 : 0;
    $r += ($a !== $b) ? 10 : 0;
    $r += ($a == $b) ? 1 : 0;
    $r += ($a != $b) ? 2 : 0;
    $r += ($a < $b) ? 3 : 0;
    $r += ($a <= $b) ? 4 : 0;
    $r += ($a >= $b) ? 5 : 0;
    return $r;
}
function boolret($a, $b) { return $a && $b; }
function boolret2($a, $b) { return $a || $b; }
function boolret3($a, $b) { return $a ?: $b; }
function coalesce($a, $b) { return $a ?? $b; }
function isone($n) { return $n === 1; }
function incs($n) {
    $i = $n;
    $a = $i++;
    $b = ++$i;
    $c = $i--;
    $d = --$i;
    return $a * 1000000 + $b * 10000 + $c * 100 + $d;
}
function rec2($n, $acc) {
    if ($n <= 0) { return $acc; }
    return rec2($n - 1, $acc + $n);
}
function divs($a, $b) { return $a / $b; }
function mods($a, $b) { return $a % $b; }
function shifty($a, $b) { return ($a << $b) + ($a >> $b); }
function ovf($a) { return $a * $a; }
function casty($a) { return (int)$a + (bool)$a; }
function nested($n) { if ($n > 2) { return nested($n - 1) + nested($n - 2); } return $n; }

var_dump(sumloop(10));
var_dump(sumloop(0));
var_dump(sumloop(1000));
var_dump(clamp(3, 5));
var_dump(mixed(7, 3));
var_dump(mixed(-7, 3));
var_dump(boolret(1, 0));
var_dump(boolret(5, 2));
var_dump(boolret2(0, 0));
var_dump(boolret2(0, 7));
var_dump(boolret3(0, 9));
var_dump(boolret3(4, 9));
var_dump(coalesce(5, 6));
var_dump(isone(1));
var_dump(isone(2));
var_dump(isone(true));
var_dump(incs(10));
var_dump(rec2(100, 0));
var_dump(divs(6, 3));
var_dump(divs(7, 2));
var_dump(mods(7, 3));
var_dump(mods(-7, 3));
var_dump(shifty(5, 2));
var_dump(ovf(100000));
var_dump(casty(0));
var_dump(casty(3));
var_dump(nested(10));
try { divs(1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
try { mods(1, 0); } catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
try { shifty(1, -1); } catch (ArithmeticError $e) { echo $e->getMessage(), "\n"; }
var_dump(divs(PHP_INT_MIN, -1));
var_dump(mods(PHP_INT_MIN, -1));
var_dump(ovf(PHP_INT_MAX));
