<?php
// error paths: bad input, division by zero, ZPP types (ext/bcmath)
function t(callable $f) {
    try { var_dump($f()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
}
t(fn() => bcadd("abc", "1"));
t(fn() => bcadd("1", "1.2.3"));
t(fn() => bcdiv("1", "0"));
t(fn() => bcmod("1", "0"));
t(fn() => bcpow("0", "-1"));
t(fn() => bcpow("2", "1.5"));
t(fn() => bcsqrt("-1"));
t(fn() => bcpowmod("2", "10", "0"));
t(fn() => bcpowmod("2.5", "10", "3"));
t(fn() => bcscale(-1));
$n = new BcMath\Number("100.0000");
t(fn() => $n->powmod(1, 1));
t(fn() => $n->add([]));
t(fn() => $n->pow("1.5"));
t(fn() => $n + "a");
t(fn() => $n->__construct("5"));
t(fn() => new BcMath\Number("nope"));
// runtime ini_set of bcmath.scale
var_dump(ini_set("bcmath.scale", "2"), bcdiv("1", "8"));
var_dump(ini_set("bcmath.scale", "-2"), bcdiv("1", "8"));
