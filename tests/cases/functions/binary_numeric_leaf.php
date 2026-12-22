<?php
function leaf_add($a, $b) { return $a + $b; }
function leaf_sub($a, $b) { return $a - $b; }
function leaf_mul($a, $b) { return $a * $b; }
function leaf_local($a, $b) { $sum = $a; $sum += $b; return $sum; }
function leaf_second_slot($a, $b) { $b = $a; $b += $b; return $b; }
function leaf_typed(int $a, int $b): int { return $a + $b; }

$ref = 7;
$out = [
    leaf_add(2, 3),
    leaf_sub(9, 4),
    leaf_mul(6, 7),
    leaf_local(8, 9),
    leaf_second_slot(2, 3),
    leaf_add(1.5, 2.25),
    leaf_add('2', 3),
    leaf_add(PHP_INT_MAX, 1),
    leaf_typed(4, 5),
];
$out[] = leaf_add($ref, 2);
var_export($out);
