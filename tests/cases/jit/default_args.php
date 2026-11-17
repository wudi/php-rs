<?php
// A compiled function may omit trailing optional scalar parameters. The JIT
// supplies their literal defaults at the call site, so Recv still sees one
// word per parameter. Defaults needing runtime evaluation decline to the
// interpreter; diagnostics and semantics must stay identical.

function add($a, $b = 10) { return $a + $b; }
function scale($a, $b = 3, $c = 4) { return $a * $b + $c; }
function with_null($a = null) { return $a === null ? 'null' : 'value'; }
function with_bool($a, $flag = true) { return $flag ? "yes:$a" : "no:$a"; }
function with_float($a, $f = 1.5) { return $a + $f; }
function with_str($a, $s = "def") { return $a . $s; }
function typed(int $a, int $b = 7): int { return $a - $b; }

// fast path: omitted defaults, every scalar tag
var_dump(add(5));
var_dump(add(5, 2));
var_dump(scale(2));
var_dump(scale(2, 5));
var_dump(scale(2, 5, 6));
var_dump(with_null());
var_dump(with_null(3));
var_dump(with_bool('x'));
var_dump(with_bool('x', false));
var_dump(with_float(2));
var_dump(with_float(2, 3.25));
var_dump(with_str('a'));
var_dump(with_str('a', 'xyz'));
var_dump(typed(10));
var_dump(typed(10, 3));

// repeated calls force JIT entry with and without defaults
$n = 0;
for ($i = 0; $i < 30000; $i++) {
    $n += add(1);          // default b=10
    $n += add(1, 2);       // explicit b
    $n += scale(2);        // two defaults
    $n += typed(9);        // typed default
}
var_dump($n);

// named arguments -> declines JIT (call.named), still correct
var_dump(add(a: 5, b: 2));
var_dump(scale(2, c: 6));
// too few args (below required) -> ArgumentCountError, declines JIT
try { var_dump(add()); } catch (ArgumentCountError $e) { echo get_class($e), "\n"; }
// wrong type on a typed default -> TypeError on the slow path
try { var_dump(typed("x")); } catch (TypeError $e) { echo get_class($e), "\n"; }

// defaults that need runtime evaluation decline to RecvInit in the interpreter
define('DEFK', 42);
function dyn_default($a = DEFK) { return $a; }
var_dump(dyn_default());
var_dump(dyn_default(9));

echo "done\n";
