<?php
function forward_math($a, $b) {
    if ($a < $b) {
        $a += $b;
    } else {
        $a -= $b;
    }
    if ($a < 0) {
        return $a * 2;
    }
    return $a + 3;
}

$warm = 'forward_math';
for ($i = 0; $i < 24; $i++) {
    $warm(2, 5);
}

var_dump(forward_math(2, 5), forward_math(-8, 1), forward_math(5, 2));
var_dump(forward_math(PHP_INT_MAX - 1, 0), forward_math(PHP_INT_MAX - 1, PHP_INT_MAX));
