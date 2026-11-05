<?php
// Null is a real slot tag: the word is 0 and the tag gives it its meaning.
// Cross-function returns use ST_NULL, so a callee's null stays compiled too.
function nothing() { return null; }
function local_null($n) { $x = null; return $x; }
function through_call($n) { return nothing(); }
function identical($n) { return null === null; }
function different($n) { return null !== 0; }
function bool_cast($n) { return (bool)null; }
function int_cast($n) { return (int)null; }
function float_cast($n) { return (float)null; }
function string_cast($n) { return (string)null; }
function concat($n) { return "a" . null . "b"; }
function arithmetic($n) { return null + 3; }
function float_math($n) { return null + 1.5; }
function truth($n) { $x = null; return $x ? 1 : 2; }
function compare($n) { return null == ""; }
function order($n) { return null <=> "a"; }
function short_circuit($n) { return null || false; }
function echo_null($n) { echo null, "|"; return 1; }
function copy_null($n) { $x = null; $y = $x; return $y; }
function loop_null($n) {
    $s = 0;
    for ($i = 0; $i < $n; $i++) { $s += (int)null; }
    return $s;
}
// an op that rejects a null operand runs in the interpreter instead
function bitnot($n) { return ~null; }

var_dump(nothing(), local_null(2), through_call(2), identical(2), different(2));
var_dump(bool_cast(2), int_cast(2), float_cast(2), string_cast(2));
var_dump(concat(2), arithmetic(2), float_math(2), truth(2));
var_dump(compare(2), order(2), short_circuit(2));
var_dump(echo_null(2), copy_null(2), loop_null(4));
