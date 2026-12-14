<?php
declare(strict_types=1);

// Nested iteration must preserve both snapshots when an element changes type.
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

// An overflow after FE_FREE must not resurrect the retired snapshot.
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

$total = 0;
foreach ($inner as $key => $value) {
    $total += $key + $value;
}
var_dump($total, $outer, $inner[0], $inner[64]);
