<?php
class A { public $v = 1; private $p = 2; protected $q = 3; }
$a = new A;
debug_zval_dump($a);
$b = $a;
debug_zval_dump($a);
$arr = [$a];
debug_zval_dump($a);
$s = "hello";
debug_zval_dump($s);
debug_zval_dump("hello");
$r = &$s;
debug_zval_dump($s);
$e = [];
debug_zval_dump($e);
debug_zval_dump([]);
debug_zval_dump([1, 2]);
$x = 5;
debug_zval_dump($x);
debug_zval_dump(null, true, 1.5);
$n = new stdClass;
$n->self = $n;
debug_zval_dump($n);
