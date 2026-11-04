<?php
// zend_compile_args: a variable argument to a by-value parameter is read.
function test($var) { }
test($arr[]);
