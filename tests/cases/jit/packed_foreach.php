<?php
declare(strict_types=1);

// 1. Whole-function packed foreach (values only)
function fe_sum(array $a): int {
    $s = 0;
    foreach ($a as $v) {
        $s += $v;
    }
    return $s;
}
$nums = range(1, 5000);
echo "fe_sum=", fe_sum($nums), "\n";

// 2. Whole-function packed foreach with key => value
function fe_kv(array $a): int {
    $s = 0;
    foreach ($a as $k => $v) {
        $s += $k * $v;
    }
    return $s;
}
echo "fe_kv=", fe_kv(range(1, 1000)), "\n";

// 3. Whole-function float foreach
function fe_float(array $a): float {
    $s = 0.0;
    foreach ($a as $v) {
        $s += $v * 0.5;
    }
    return $s;
}
echo "fe_float=", fe_float(array_fill(0, 1000, 3.0)), "\n";

// 4. Top-level OSR foreach (both value-only and key => value)
$top_sum = 0;
foreach ($nums as $k => $v) {
    $top_sum += $v - $k;
}
echo "top_fe=$top_sum\n";

// 5. Heterogeneous array mid-foreach deopt (must resume at exact iterator position!)
$mixed = array_fill(0, 300, 2);
$mixed[200] = 3.5;
$ms = 0;
foreach ($mixed as $k => $v) {
    $ms += $v;
}
var_dump($ms);

// 6. Whole-function heterogeneous foreach deopt (materializes FeIter::Arr at exact pos!)
function fe_mixed(array $a) {
    $s = 0;
    foreach ($a as $v) {
        $s += $v;
    }
    return $s;
}
var_dump(fe_mixed($mixed));

// 7. Sparse array with hole (unset) must NOT skip or corrupt keys
$sparse = [10, 20, 30, 40, 50];
unset($sparse[2]);
$sp_k = 0;
$sp_v = 0;
foreach ($sparse as $k => $v) {
    $sp_k += $k;
    $sp_v += $v;
}
echo "sparse_k=$sp_k sparse_v=$sp_v\n";

// 8. Empty array foreach
echo "empty=", fe_sum([]), "\n";
