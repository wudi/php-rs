<?php
// array_fill: a count of 0 returns an empty array whatever $start is, and a
// table past HT_MAX_SIZE aborts before allocating (array.c:2809-2850,
// zend_hash.c:123)
var_dump(array_fill(0, 0, true));
var_dump(array_fill(0.0, 0.0, 'x'));
var_dump(array_fill(-5, 3, 'x'));
var_dump(array_fill(5, 3, 'x'));

try {
    array_fill(0, 2147483647, 1);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

// array_merge checks the total element count first (array.c:4346)
$power = 20;
$arr = range(0, 2 ** $power);
try {
    array_merge(...array_fill(0, 2 ** (32 - $power), $arr));
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
