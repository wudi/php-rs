<?php
// requires: ffi

$ffi = FFI::cdef();
$values = $ffi->new('int[8]');
for ($i = 0; $i < 8; ++$i) {
    $values[$i] = $i * 10;
}
$left = $values + 1;
$right = $values + 6;
var_dump($right - $left, $left - $right, $right - $values, $values - $right);
var_dump(($values + 8) - $left, $right[0]);

$constant = $ffi->cast('const int *', $right);
var_dump($constant - $left, $left - $constant);
$grid = $ffi->new('int[3][2]');
var_dump(($grid + 3) - ($grid + 1));

$null = $ffi->cast('int *', null);
var_dump($null - $null);

$bytes = $ffi->cast('char *', $right);
$fallback = $right - $bytes;
var_dump($fallback[0]);
