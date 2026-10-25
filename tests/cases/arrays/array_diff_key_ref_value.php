<?php
// a reference whose only holder is the source array is unwrapped into the
// result, so the copy is a plain value (array.c:5207)
$a = array_flip([1, 6, 2]);
foreach ($a as $k => &$el) {
    $el = $k * 2;
}
var_dump(array_diff_key($a, [1 => 1]));
var_dump(array_diff($a, [1]));
var_dump(array_intersect_key($a, $a));
