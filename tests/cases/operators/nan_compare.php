<?php
// NaN is not comparable: the engine used to recurse on the same pair when the
// other operand was an array.
$nan = fdiv(0, 0);
var_dump($nan == 0);
var_dump($nan == []);
var_dump([] == $nan);
var_dump($nan <=> 0);
var_dump($nan <=> []);
var_dump([] <=> $nan);
var_dump($nan == null);
var_dump($nan == true);
