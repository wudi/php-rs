<?php
// array_merge_recursive/array_map copy with ZVAL_COPY/zval_add_ref, so a
// reference the source alone holds is unwrapped (array.c:4134, 5255)
$x = 24;
$arr1 = [42];
$arr2 = [&$x];
unset($x);
var_dump(array_merge_recursive($arr1, $arr2));

$arr = ['k1' => 'v1', 'k2' => 'v2'];
$arr[] = &$arr['k1'];
var_dump(array_map(null, $arr));
var_dump(array_map(null, $arr, $arr)[0]);

// the rows of a multi-array map keep the reference
$m = array_map(null, ['a' => &$arr['k1']]);
var_dump($m);
