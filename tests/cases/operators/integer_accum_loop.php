<?php
$sum = 0;
for ($i = 0; $i < 1000; $i++) {
    $sum += $i + 1;
}
var_dump($sum);

$sum = PHP_INT_MAX - 1;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum, gettype($sum));

$sum = 0;
$alias =& $sum;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum, $alias);

$sum = 0.0;
for ($i = 0; $i < 3; $i++) {
    $sum += $i + 1;
}
var_dump($sum);
