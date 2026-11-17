<?php
// `switch` compares loosely (CASE) and `match` strictly (CASE_STRICT); both
// are comparisons on compiled values. A bool operand compares as truthiness,
// as in the interpreter.

function sw($x) {
    switch ($x) {
        case 1: return 10;
        case 2:
        case 3: return 23;          // fallthrough
        default: return 30;
    }
}
var_dump(sw(1), sw(2), sw(3), sw(9));

function match_all($x) {
    return match ($x) { 1, 2 => 12, 3 => 30, default => 99 };
}
var_dump(match_all(1), match_all(2), match_all(3), match_all(7));

// no default: an unhandled value throws
function match_some($x) {
    return match ($x) { 1 => 1, 2 => 2 };
}
var_dump(match_some(1));
try { var_dump(match_some(3)); } catch (\UnhandledMatchError $e) { echo get_class($e), "\n"; }

// switch on a bool compares truthiness
function sw_bool($a) {
    switch ($a > 0) {
        case 2: return 1;
        case 0: return 2;
    }
    return 0;
}
var_dump(sw_bool(5), sw_bool(-5));

// loose comparison with a bool operand: PHP casts the other side to bool
function loose($a, $b) { $t = $a < $b; return $t == 2 ? 1 : 0; }
function loose_ne($a, $b) { $t = $a < $b; return $t != 2 ? 1 : 0; }
function less($a, $b) { $t = $a > $b; return $t < 2 ? 1 : 0; }
function ship($a, $b) { $t = $a < $b; return ($t <=> 2) + 5; }
var_dump(loose(1, 2), loose(2, 1), loose_ne(1, 2), loose_ne(2, 1));
var_dump(less(1, 2), less(2, 1), ship(1, 2), ship(2, 1));

// strict comparison still tells bool from int
function strict($a, $b) { $t = $a < $b; return $t === 1 ? 1 : 0; }
var_dump(strict(1, 2), strict(1, 1));

// switch inside a loop stays on the fast path
function sw_sum($n) {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        switch ($i % 4) {
            case 0: $s += 1; break;
            case 1: $s += 2; break;
            case 2: continue 2;
            default: $s += 4;
        }
        $s += 100;
    }
    return $s;
}
var_dump(sw_sum(12));
