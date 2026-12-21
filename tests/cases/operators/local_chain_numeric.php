<?php
function local_chain($value, $rate, $offset) {
    $value *= $rate;
    $value += $offset;
    return $value;
}

var_dump(local_chain(2, 3, 4));
var_dump(local_chain(PHP_INT_MAX, 2, 1));

$value = 2;
$alias =& $value;
var_dump(local_chain($alias, 3, 4), $value);
