<?php
function numeric_chain($a, $b, $c, $d) {
    return $a + $b + $c + $d;
}

var_dump(numeric_chain(1, 2, 3, 4));
var_dump(numeric_chain(PHP_INT_MAX, 1, 2, 3));

$value = 1;
$alias =& $value;
var_dump(numeric_chain($alias, 2, 3, 4), $value);
