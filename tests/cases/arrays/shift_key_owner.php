<?php
$key = str_repeat('k', 17);
$array = [$key => 1, 'tail' => 2];
var_dump(array_shift($array));
debug_zval_dump($key);
var_dump($array);
