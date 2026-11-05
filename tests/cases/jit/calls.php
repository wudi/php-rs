<?php
// Calls to another compiled function: a resolved callee is called directly
// from the compiled body; one that is not (defaulted parameter, unresolved,
// or returning null) deoptimises the call.

function add2($a, $b) { return $a + $b; }
function sq($x) { return $x * $x; }

function chain($n) {
    $s = 0;
    for ($i = 0; $i < $n; $i++) { $s = add2($s, sq($i)); }
    return $s;
}
var_dump(chain(10), chain(0));

// mutual recursion, resolved on the first compiled invocation
function ev($n) { return $n == 0 ? 1 : od($n - 1); }
function od($n) { return $n == 0 ? 0 : ev($n - 1); }
var_dump(ev(10), od(10), ev(1001), od(1001));

// zero-argument callee
function seven() { return 7; }
function use_seven($x) { return seven() + $x; }
var_dump(use_seven(1));

// a call is an argument to another call: each nesting depth has its own
// argument buffer, so the inner call cannot clobber the outer's arguments
function poly($x) { return add2(sq($x), sq($x + 1)); }
var_dump(poly(3));

// a callee whose int division turns into a float returns a float tag
function half($x) { return $x / 2; }
function apply_half($x) { return half($x) + 1; }
var_dump(apply_half(4), apply_half(5));

// a callee that divides by zero deopts through the caller
function ratio($a, $b) { return $a / $b; }
function safe($a, $b) { return ratio($a, $b) + 0; }
var_dump(safe(6, 3));
try { var_dump(safe(1, 0)); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }

// a callee with a defaulted parameter cannot be called from compiled code
function with_default($a, $b = 3) { return $a + $b; }
function call_default($x) { return with_default($x); }
var_dump(call_default(4));

// a builtin call is lowered natively
function strlen_plus($s) { return strlen($s) + 1; }
var_dump(strlen_plus("abcd"));

// a bool argument crosses at its own tag, and a callee that returns the bool
// hands its tag back to the caller's analysis
function ident($x) { return $x; }
function pass_flag($a, $b) { $t = $a < $b; return ident($t); }
var_dump(pass_flag(1, 2), pass_flag(2, 1));

// a callee that can return null: the null path deopts
function maybe($x) { if ($x) { return 1; } }
function use_maybe($x) { return maybe($x) + 1; }
var_dump(use_maybe(1), use_maybe(0));

// a callee that returns a bool hands its tag back to the caller
function is_pos($x) { return $x > 0; }
function use_pred($x) { if (is_pos($x)) { return 1; } return 0; }
var_dump(use_pred(5), use_pred(-1));

// a compiled callee may itself recurse
function fib2($n) { return $n < 2 ? $n : fib2($n - 1) + fib2($n - 2); }
function call_fib2($n) { return fib2($n); }
var_dump(call_fib2(10));

// three levels: the middle one is compiled and passes its table down
function l3($x) { return $x + 1; }
function l2($x) { return l3($x) * 2; }
function l1($x) { return l2($x) + l3($x); }
var_dump(l1(5));

// int return tags across a call, including integer overflow
function big($n) { return $n * 4611686018427387904; }
function use_big($n) { return big($n); }
var_dump(use_big(1), use_big(3));

// a string, bool or float argument crosses a compiled call at the tag it has
// at the site; the callee is compiled for exactly that signature
function slen($s) { return strlen($s); }
function call_slen($s) {
    $t = 0;
    for ($i = 0; $i < 4; $i++) { $t += slen($s); }
    return $t;
}
function flag($b) { return $b ? 10 : 20; }
function call_flag($b) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += flag($b); }
    return $t;
}
function positive($x) { return $x > 0 ? 1 : 0; }
function call_pos($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += positive($x); }
    return $t;
}
function shout2($s) { return strlen(strtoupper($s)); }
function call_shout($s) { return shout2($s) + slen($s); }
var_dump(call_slen("abcd"), call_flag(true), call_flag(false));
var_dump(call_pos(1.5), call_pos(-0.5));
var_dump(call_shout("abc"));

// a second variant whose site sends other tags than the variant that built the
// shared callee table is not compiled: it stays interpreted and stays right
function addone($x) { return $x + 1; }
function twice_add($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += addone($x); }
    return $t;
}
var_dump(twice_add(1), twice_add(1.5), twice_add(2));

// a call result carries its callee's return tag: float, bool or string
function halfr($x) { return $x / 2.0; }
function is_even($x) { return ($x & 1) == 0; }
function tag($x) { if ($x > 0) { return "pos"; } return "neg"; }
function ret_float($n) {
    $t = 0.0;
    for ($i = 0; $i < $n; $i++) { $t += halfr($i); }
    return $t;
}
function ret_bool($n) {
    $c = 0;
    for ($i = 0; $i < $n; $i++) { if (is_even($i)) $c++; }
    return $c;
}
function ret_str($n) {
    $c = 0;
    for ($i = 0; $i < $n; $i++) { $s = tag($i - 1); $c += strlen($s); }
    return $c;
}
var_dump(ret_float(4), ret_bool(5), ret_str(3));

// a call result is an argument to another call, builtin or user, and the
// callee is compiled for the tag it has there
function twice($x) { return $x * 2; }
function plus($x) { return $x + 1; }
function nested($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += twice(plus($x)); }
    return $t;
}
function shout($s) { return strtoupper($s); }
function nested_builtin($s) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += strlen(shout($s)); }
    return $t;
}
function pick($x) { return $x > 0 ? 10 : 20; }
function nested_float($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += (int) halfr(pick($i)); }
    return $t;
}
var_dump(nested(2), nested_builtin("ab"), nested_float(1));
