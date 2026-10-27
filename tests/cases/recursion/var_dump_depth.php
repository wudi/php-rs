<?php
// var.c:45/265: an element met below the stack limit prints "nesting level
// too deep" instead of recursing. The depth at which that happens is machine
// dependent, so only the presence of the guard text is asserted.
ini_set('memory_limit', '-1');
$a = [];
for ($i = 0; $i < 50000; $i++) {
    $a = [$a];
}
ob_start();
var_dump($a);
$dump = ob_get_clean();

ob_start();
debug_zval_dump($a);
$debug = ob_get_clean();
var_dump(str_contains($dump, 'nesting level too deep'));
var_dump(str_contains($debug, 'nesting level too deep'));
