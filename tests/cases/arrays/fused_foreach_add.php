<?php
$values = [1, 2, 3, 4];
$sum = 0;
foreach ($values as $value) {
    $sum = $sum + $value;
}

$mixed = [1, '2', 3];
$mixed_sum = 0;
foreach ($mixed as $value) {
    $mixed_sum = $mixed_sum + $value;
}

$bound = 0;
$bound_ref =& $bound;
foreach ($values as $value) {
    $bound_ref = $bound_ref + $value;
}

var_export([$sum, $value, $mixed_sum, $bound]);
