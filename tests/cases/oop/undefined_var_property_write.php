<?php
// A plain BP_VAR_W property write on an undefined variable creates null
// silently (_get_zval_ptr_cv); the read-write form used by compound
// assignment reports the variable. Either way the error names the property.
try {
    $n->a = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($n);
unset($n);
try {
    $n->a += 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
