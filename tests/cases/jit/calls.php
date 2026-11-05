<?php
// Calls to another compiled function: a resolved callee is called directly
// from the compiled body; one that is not (builtin, defaulted parameter,
// unresolved) deoptimises the call.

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

// nested call setup is outside the compiled subset: still correct
function poly($x) { return add2(sq($x), sq($x + 1)); }
var_dump(poly(3));

// a callee whose int operation turns into a float deopts the caller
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

// a call to a builtin leaves the caller interpreted
function strlen_plus($s) { return strlen($s) + 1; }
var_dump(strlen_plus("abcd"));

// a bool argument reaches the callee at its own tag; a callee that returns the
// bool has no int return tag to promise the caller, so the site deoptimises
function ident($x) { return $x; }
function pass_flag($a, $b) { $t = $a < $b; return ident($t); }
var_dump(pass_flag(1, 2), pass_flag(2, 1));

// a callee that can return null: the null path deopts
function maybe($x) { if ($x) { return 1; } }
function use_maybe($x) { return maybe($x) + 1; }
var_dump(use_maybe(1), use_maybe(0));

// a callee that returns a bool cannot be called from compiled code (the
// caller's analysis would need its tag): it stays interpreted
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
function pos($x) { return $x > 0 ? 1 : 0; }
function call_pos($x) {
    $t = 0;
    for ($i = 0; $i < 3; $i++) { $t += pos($x); }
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
