<?php
function trackTruth($value, &$calls) {
    $calls++;
    return $value;
}
function combineTruth($left, $right) {
    $calls = 0;
    $a = $left && trackTruth($right, $calls);
    $b = $left || trackTruth($right, $calls);
    $c = !trackTruth($left, $calls) && ($right || trackTruth('0', $calls));
    $d = (trackTruth($left, $calls) && $right) || !$left;
    $e = isset($left, $right, $calls);
    if (($left || $right) && !$c) ++$calls;
    echo json_encode([$a, $b, $c, $d, $e, $calls]), "\n";
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
foreach ([null, false, true, 0, -1, -0.0, 0.25, '', '0', '00', [], [0], new stdClass, fdiv(0, 0)] as $value) {
    combineTruth($value, false);
    combineTruth(0, $value);
    combineTruth(1, $value);
}
$truth = '0';
$ref =& $truth;
var_dump($ref && $missing, $ref || $missing);
$truth = true;
var_dump($ref && $missing, $ref || $missing);
restore_error_handler();

class TruthLifetime {
    public function __destruct() { echo "drop\n"; }
}
function effect() {
    echo "effect\n";
    return 'ok';
}
var_dump((new TruthLifetime) && effect());
var_dump(effect() && [new TruthLifetime]);
var_dump([new TruthLifetime] || effect());
$count = 0;
do {
    ++$count;
} while (($count < 3000 && $count !== 12) || $count === 12);
var_dump($count);

function bitConditions($bits) {
    $calls = 0;
    $and = ($bits & 1) && trackTruth($bits & 2, $calls);
    $or = ($bits ^ 3) || trackTruth($bits | 4, $calls);
    $negated = !($bits & 4);
    if ($bits & 2) ++$calls;
    if (!(($bits & 1) && ($bits & 2)) || ($bits & 4)) ++$calls;
    echo json_encode([$bits, $and, $or, $negated, $calls]), "\n";
}
foreach ([-1, 0, 1, 2, 3, 4, 7, PHP_INT_MIN, PHP_INT_MAX] as $bits) bitConditions($bits);
$bits = 7;
do {
    echo $bits, "\n";
    --$bits;
} while ($bits & 3);
