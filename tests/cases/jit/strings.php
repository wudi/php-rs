<?php
// A string slot holds a pointer to a ZStr the call's arena owns; concat,
// comparison and truthiness go through the interpreter's own helpers, so the
// conversion and numeric-string rules are the same.

function name($i) { return "item" . $i; }
function mixed($n) {
    return "v" . ($n + 0.5) . " b" . ($n > 0) . " i" . $n . " s" . "!";
}
function build($n) {
    $s = "";
    for ($i = 0; $i < $n; $i++) {
        $s .= $i;
        $s .= ",";
    }
    return $s;
}
function grow($n) {
    $s = "x";
    for ($i = 0; $i < $n; $i++) {
        $s = $s . "y";
    }
    return $s;
}
function cmps($n) {
    $a = "abc" . $n;
    $b = "abd" . $n;
    $r = 0;
    if ($a == $b) $r += 1;
    if ($a != $b) $r += 2;
    if ($a < $b) $r += 4;
    if ($a <= $b) $r += 8;
    if ($a === $b) $r += 16;
    if ($a !== $b) $r += 32;
    $r += $a <=> $b;
    return $r;
}
function same($n) {
    $a = "abc" . $n;
    $b = "abc" . $n;
    $r = 0;
    if ($a == $b) $r += 1;
    if ($a === $b) $r += 2;          // equal bytes, distinct buffers?
    if ($a <=> $b) $r += 4;
    return $r + ($a === "abc" . $n ? 8 : 0);
}
function numcmp($n) {
    $a = "" . $n;                     // "5": a numeric string
    $b = "05";
    $r = 0;
    if ($a == $b) $r += 1;            // numeric strings compare as numbers
    if ($a === $b) $r += 2;
    if ($a < $b) $r += 4;
    $r += $a <=> $b;
    return $r;
}
function truthy_strings() {
    $r = 0;
    $empty = "" . "";
    $zero = "0";
    $nonempty = "1";
    if ($empty) $r += 1;
    if ($zero) $r += 2;
    if ($nonempty) $r += 4;
    if ($zero == 0) $r += 8;
    if (!$zero) $r += 16;
    $t = $nonempty ? "y" : "n";
    return $r + ($t === "y" ? 100 : 0);
}
function switch_str($n) {
    $s = "dir" . $n;
    switch ($s) {
        case "dir1": return 1;
        case "dir2":
        case "dir3": return 2;
        default: return 9;
    }
}
// a copy must be a separate string: appending to one must not be seen by
// the other, and a literal must never be mutated in place
function alias_copy($n) {
    $s = "base" . $n;
    $a = $s;
    $s .= "-x";
    return $a . "|" . $s;
}
function alias_lit($n) {
    $s = "lit";
    $s .= "-" . $n;
    return $s;
}
function alias_elvis($n) {
    $s = "v" . $n;
    $t = $s ?: "d";
    $s .= "!";
    return $t . "|" . $s;
}
function alias_coalesce($n) {
    $s = "w" . $n;
    $t = $s ?? "d";
    $s .= "?";
    return $t . "|" . $s;
}
function alias_self($n) {
    $s = "ab" . $n;
    $s .= $s;
    return $s;
}
function alias_temp($n) {
    $s = "q" . $n;
    $t = $s . $s;
    $s .= ".";
    return $t . "|" . $s;
}
function wrap($n) { return "[" . name($n) . "]"; }   // string-returning callee
function leak_check($n) {
    $s = "x" . $n;                    // allocates, then deopts
    $z = $n - $n;
    return 10 / $z;
}
function float_zero($n) {
    $s = "y" . $n;
    $f = $n + 0.0;
    return 10 / $f;
}

var_dump(name(7), mixed(3), mixed(-2));
var_dump(build(5), grow(4));
var_dump(cmps(5), same(5), numcmp(5), numcmp(7));
var_dump(truthy_strings(), switch_str(1), switch_str(2), switch_str(9));
var_dump(alias_copy(0), alias_copy(1), alias_lit(1), alias_lit(2));
var_dump(alias_elvis(3), alias_coalesce(4), alias_self(5), alias_temp(6));
var_dump(wrap(4));

// a string from a compiled callee's return, or one passed to a callee that
// appends to its own parameter: the caller's value must not see the append
function call_ret($n) {
    $s = name($n);
    $t = $s;
    $s .= "!";
    return $t . "|" . $s;
}
function pass_and_keep() {
    $t = "a" . "b";
    return $t . "|" . app($t);
}
function app($s) { $s .= "x"; return strlen($s); }
var_dump(call_ret(3), pass_and_keep());

// the arena of an abandoned native run is freed, and the interpreter's replay
// reports the error
try { var_dump(leak_check(3)); } catch (DivisionByZeroError $e) { echo get_class($e), "\n"; }
try { var_dump(float_zero(3)); } catch (DivisionByZeroError $e) { echo get_class($e), "\n"; }

// a string built in a loop and compared along the way
function scan($n) {
    $s = "";
    $hits = 0;
    for ($i = 0; $i < $n; $i++) {
        $s = "k" . $i;
        if ($s === "k7") $hits++;
        if ($s == "k11") $hits += 10;
    }
    return $s . ":" . $hits;
}
var_dump(scan(20));
