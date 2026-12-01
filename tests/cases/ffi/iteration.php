<?php
// requires: ffi

$ffi = FFI::cdef();
$array = $ffi->new('int[3]');
$array[0] = 1;
$array[1] = 2;
foreach ($array as $key => $value) {
    if ($key === 0) {
        $array[2] = 3;
    }
    var_dump($key, $value);
}

$views = [];
foreach ($array as $key => &$value) {
    $value->cdata *= 10;
    $views[$key] =& $value;
}
$value = null;
unset($value);
$views[0]->cdata += 5;
var_dump($array, $views[2]);

$matrix = $ffi->new('int[2][2]');
$matrix[1][0] = 6;
foreach ($matrix as $row) {
    $row[0] += 1;
}
var_dump($matrix[0][0], $matrix[1][0]);

try {
    foreach ($ffi->new('int') as $value) {
        var_dump($value);
    }
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}
