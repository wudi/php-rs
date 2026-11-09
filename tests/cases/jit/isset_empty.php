<?php
// isset()/empty() on a compiled CV are folded into native code. Repeated
// calls force JIT entry, so a wrong fold (a null, an empty string, an
// undefined variable, a zero) shows up as a value or warning mismatch.
function guard($x) {
    if (isset($x)) { return 1; }
    return 0;
}
function blank($x) {
    if (empty($x)) { return 1; }
    return 0;
}
function both($x) {
    return [isset($x), empty($x)];
}
$ints = [0, 1, -1];
$sum = 0;
for ($i = 0; $i < 30000; $i++) {
    $sum += guard($ints[$i % 3]);
    $sum += blank($ints[$i % 3]);
}
var_dump($sum);
// null, false, strings and arrays reach the fold too
var_dump(guard(null), blank(null));
var_dump(guard(false), blank(false));
var_dump(guard(""), blank(""), guard("0"), blank("0"), guard("x"), blank("x"));
var_dump(guard([]), blank([]), guard([1]), blank([1]));
// isset() on an undefined CV is silent and returns false
function undef_guard($n) {
    if (isset($missing)) { return 1; }
    return $n;
}
var_dump(undef_guard(7));
// an assigned null is isset=false, empty=true
function null_guard($n) {
    $v = null;
    if (isset($v)) { return 1; }
    if (empty($v)) { return 2; }
    return 3;
}
var_dump(null_guard(0));
// the result feeds a branch, so a wrong tag shows up in control flow
function flow($n) {
    $v = $n > 0 ? 5 : 0;
    return empty($v) ? "empty" : "set";
}
$r = "";
for ($i = 0; $i < 30000; $i++) { $r = flow($i % 2); }
var_dump($r);
