<?php
// the popped element can reference the array itself; unwrapping it must not
// happen while the array is mutably borrowed
$input[] = &$input;
var_dump(array_pop($input), $input);
$new_array = array(&$new_array, 1, 'two');
var_dump(array_shift($new_array), $new_array);
$new_array2 = array(&$new_array2, 2 => 1, 300 => 'two');
var_dump(array_shift($new_array2), $new_array2);
