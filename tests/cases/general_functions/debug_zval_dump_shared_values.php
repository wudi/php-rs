<?php
// the default table is the only holder of a literal default (the compiler
// consumes it), and two properties holding the same value each count as a
// holder when the dump walks the property slots in place
class B { }
class C {
    public $a = array(1, 2);
    public $b1;
    public $b2;
    public $arr1;
    public $arr2;
    function __construct() {
        $this->b1 = new B;
        $this->b2 = $this->b1;
        $this->arr1 = array("x" => 1);
        $this->arr2 = $this->arr1;
    }
}
$c = new C;
debug_zval_dump($c);
$a = $c->a;
debug_zval_dump($c->a);
unset($a);
$c2 = new C;
debug_zval_dump($c2->a);
function dump_each($values) {
    foreach ($values as $value) {
        debug_zval_dump($value);
    }
}
dump_each(array($c));
