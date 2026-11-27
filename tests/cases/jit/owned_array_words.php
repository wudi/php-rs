<?php
declare(strict_types=1);

// Reuse the same native iterator slots many times, then materialize both
// snapshots when the inner array changes element type.
function array_word_nested(array $outer, array $inner) {
    $sum = 0;
    foreach ($outer as $key => $left) {
        foreach ($inner as $index => $right) {
            $sum += $left + $right + $key + $index;
        }
    }
    return $sum;
}
$outer = [1, 2, 3];
$inner = array_fill(0, 80, 2);
var_dump(array_word_nested($outer, $inner));
$inner[64] = 2.5;
var_dump(array_word_nested($outer, $inner));

// An overflow after FE_FREE must not resurrect the retired snapshot on deopt.
function array_word_repeated(array $values, int $step) {
    $sum = 0;
    for ($round = 0; $round < 80; $round++) {
        foreach ($values as $value) {
            $sum += $value;
        }
        $sum += $step;
    }
    return $sum;
}
var_dump(array_word_repeated([1, 2, 3], 1));
var_dump(array_word_repeated([1, 2, 3], PHP_INT_MAX));

// A live interpreter snapshot moves into OSR and returns at the exact cursor.
$total = 0;
foreach ($inner as $key => $value) {
    $total += $key + $value;
}
var_dump($total, $outer, $inner[0], $inner[64]);
