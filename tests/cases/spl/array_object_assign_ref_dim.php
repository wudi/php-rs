<?php
// ASSIGN_REF into an ArrayObject/ArrayIterator dimension goes through
// read_dimension(BP_VAR_W), so the slot itself becomes a reference; a NULL
// offset (`$a[] = &$x`) is not a slot and errors.
$x = 1;
$a = new ArrayObject([0]);
$a[0] = &$x;
$x = 5;
var_dump($a, $a->getArrayCopy());

$i = new ArrayIterator([0]);
$i[0] = &$x;
$x = 6;
var_dump($i);

$y = 1;
$b = new ArrayObject([0]);
try {
    $b[] = &$y;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($b);

// a missing key is created and bound
$c = new ArrayObject();
$c['k'] = &$y;
$y = 9;
var_dump($c['k']);
