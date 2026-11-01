<?php
// A float array offset can warn, and that warning's error handler can destroy
// the array under the lookup (zend_find_array_dim_slow's GC_TRY_ADDREF guard).
set_error_handler(function ($no, $str) {
    global $ary;
    $ary = null;
    echo "err: $str\n";
});

$ary = [0 => "zero"];
var_dump(isset($ary[1.0E+42]));
var_dump($ary);

$ary = [0 => "zero"];
var_dump(array_key_exists(1.0E+42, $ary));

$ary = [0 => "zero"];
var_dump($ary[1.0E+42] ?? "default");

// an immutable (literal) table cannot be destroyed: the lookup just misses
var_dump(isset([1][1.0E+42]));
