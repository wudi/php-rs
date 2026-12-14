<?php
$value = str_repeat('abc', 3);
define('SHARED_LEFT', $value);
define('SHARED_RIGHT', $value);
define('SEPARATE', str_repeat('abc', 3));
eval(<<<'PHP'
function left_value() { return SHARED_LEFT; }
function right_value() { return SHARED_RIGHT; }
debug_zval_dump(left_value(), right_value(), SEPARATE);
debug_zval_dump(constant('SHARED_LEFT'), constant('SEPARATE'));
PHP);
debug_zval_dump($value);
