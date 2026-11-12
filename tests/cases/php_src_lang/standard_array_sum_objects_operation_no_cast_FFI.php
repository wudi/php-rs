<?php
// requires: ffi

$x = FFI::cdef()->new("int[2]");
$x[0] = 10;
$x[1] = 25;

$input = [$x, 1];

echo "array_sum() version:\n";
var_dump(array_sum($input));

echo "array_reduce() version:\n";
var_dump(array_reduce($input, fn($carry, $value) => $carry + $value, 0));
?>
