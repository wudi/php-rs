<?php
// `is_int()` and friends compile to the dedicated TYPE_CHECK opcode. Its
// answer follows from the operand's static tag, so the loop below stays
// native and folds every question to a constant. A value the analysis cannot
// name (a run-time numeric kind, an undefined variable) leaves the answer to
// the interpreter.

function ask(int $n, string $s, array $a, bool $b, float $f) {
    $sum = 0;
    for ($i = 0; $i < 1000; $i++) {
        $sum += is_int($n) ? 1 : 0;
        $sum += is_integer($n) ? 1 : 0;
        $sum += is_long($n) ? 1 : 0;
        $sum += is_scalar($n) ? 1 : 0;
        $sum += is_string($s) ? 1 : 0;
        $sum += is_array($a) ? 1 : 0;
        $sum += is_bool($b) ? 1 : 0;
        $sum += is_float($f) ? 1 : 0;
        $sum += is_null(null) ? 1 : 0;
        $sum += is_int($s) ? 1 : 0;
    }
    return $sum;
}

var_dump(ask(7, "x", [1, 2], true, 1.5));

// a discarded result, and the questions on literals
is_int(1);
var_dump(
    is_int(1),
    is_string("a"),
    is_array([]),
    is_bool(false),
    is_float(1.5),
    is_null(null),
    is_scalar("a"),
    is_object(new stdClass)
);

// a run-time-kind quotient is not one static tag
$q = 7 / 2;
var_dump(is_int($q), is_float($q));

// an undefined variable warns and answers false
var_dump(is_int($undef));
