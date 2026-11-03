<?php
// increment_function's error stays pending, then the readonly write error
// chains it as `previous` (zend_post_incdec_overloaded_property).
class T {
    public readonly object $p;
    public readonly int $i;
    public function __construct() {
        $this->p = new stdClass;
        $this->i = 1;
    }
}
$t = new T;
foreach (['p++', 'p--', 'i++', 'p += 1'] as $expr) {
    try {
        eval('$t->' . $expr . ';');
    } catch (Error $e) {
        echo get_class($e), ': ', $e->getMessage(), "\n";
        $prev = $e->getPrevious();
        echo 'previous: ', $prev === null ? 'none' : get_class($prev) . ': ' . $prev->getMessage(), "\n";
    }
}
