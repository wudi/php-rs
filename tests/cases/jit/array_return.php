<?php
// A compiled function can return an array. The arena owns the array during
// the native call; the caller clones the Rc before the arena is dropped, so
// the value stays alive. Repeated calls force JIT entry.
function make_ints($n) {
    if ($n < 0) { return []; }
    $a = [1, 2, 3];
    for ($i = 0; $i < $n; $i++) { $a[] = $i; }
    return $a;
}
function make_strs($n) {
    if ($n === 0) { return []; }
    return ["a", "b", "c"];
}
function copy_and_write($a) {
    $b = $a;
    $b[0] = 999;
    return $b;
}
function literal($n) {
    if ($n < 0) { return [0]; }
    return [10, 20, 30];
}
function typed($n): array {
    if ($n < 0) { return []; }
    return [7, 8, 9];
}
$s = 0;
$r = [];
for ($i = 0; $i < 30000; $i++) {
    $x = make_ints($i % 5);
    $s += count($x);
    $r = make_strs($i % 2);
}
var_dump($s, $r);
// the in-body write must not reach the caller's array (copy-on-write)
$base = [1, 2, 3];
$w = [];
for ($i = 0; $i < 30000; $i++) { $w = copy_and_write($base); }
var_dump($w, $base);
// returned arrays stay valid and independent across many calls
$acc = 0;
for ($i = 0; $i < 30000; $i++) {
    $l = literal(1);
    $acc += $l[2];
}
var_dump($acc, $l);
var_dump(typed(1), typed(-1));
// a returned array can be modified by the caller without a use-after-free
$z = make_ints(3);
$z[] = 42;
var_dump($z);
// the caller's write separates from the compiled body's own Rc
$c = copy_and_write($base);
$c[1] = -1;
var_dump($c, $base);
