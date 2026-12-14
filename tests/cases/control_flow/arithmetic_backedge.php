<?php
function sumItems($items) {
    $sum = 0;
    foreach ($items as $value) $sum = $sum + $value;
    return [$sum, $value ?? null];
}
function countKeys($items) {
    $total = 0;
    foreach ($items as $key => $value) $total += $key;
    return [$total, $key ?? null, $value ?? null];
}
function counter($i, $end) {
    while ($i < $end) $i += 3;
    return $i;
}
$values = range(1, 150000);
unset($values[5], $values[9999]);
var_dump(sumItems($values), countKeys($values), counter(2, 400001));
var_dump(sumItems([]), sumItems([PHP_INT_MAX, 1]), sumItems([1, 2.5, '3']));
$ref = 3;
var_dump(sumItems([1, &$ref, 2]), $ref);
foreach ([2, 6] as $value) {
    if ($value === 2) $total = $value * 3;
    else $total += 2;
    var_dump($total);
}
