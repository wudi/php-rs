<?php
// ZEND_ASSIGN_DIM separates the array before it dereferences OP_DATA, so a
// reference to the same array is appended as the array itself.
$a = [];
$tmp = &$a;
$a[] = $tmp;
var_dump($a[0] === $a);
var_dump(count($a));

$b = [];
$b[] = &$b;
var_dump($b[0] === $b);

// a plain (non-reference) copy stays a snapshot
$c = [1];
$c[] = $c;
var_dump($c[1] === $c);
var_dump($c[1]);
