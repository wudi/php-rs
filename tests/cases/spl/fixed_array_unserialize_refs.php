<?php
// SplFixedArray::__unserialize() accepts data on a zero-sized array and
// dereferences the elements (gh20614).
$fa = new SplFixedArray(0);
$nr = 1;
$array = [&$nr];
$fa->__unserialize($array);
var_dump($fa);
unset($fa[0]);
var_dump($fa);
