<?php
// $ao[$k]++ is a BP_VAR_RW fetch in Zend (FETCH_DIM_INCDEC), so a missing key
// warns and is created; the same for += and a null offset (empty string).
$y = new ArrayObject();
var_dump($y[NULL]);
var_dump($y[NULL]++);
var_dump($y->getArrayCopy());

$z = new ArrayObject();
var_dump($z['x']++);
var_dump($z['y'] += 1);
var_dump($z->getArrayCopy());
