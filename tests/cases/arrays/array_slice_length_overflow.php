<?php
// a huge length is compared as unsigned offset+length, so it clamps to the
// end instead of overflowing (array.c:3990)
$input = ['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4];
var_dump(array_slice($input, 1, PHP_INT_MAX));
var_dump(array_slice($input, 0, PHP_INT_MAX, true));
var_dump(array_slice($input, -PHP_INT_MAX, PHP_INT_MAX));
var_dump(array_slice($input, 1, -PHP_INT_MAX));
var_dump(array_slice($input, 2, -1));
