<?php
// `zend_check_magic_method_implementation` runs after the body compiles, at
// the declaration line, in Zend's own check order.
$cases = [
    'class A { static protected function __toString($a, $b) {} }',
    'class A { static function __serialize($a) {} }',
    'class A { function __set(\Countable $n, $v) {} }',
    'class A { function __call(string $n, \Arguments $a) {} }',
    'class A { static function __callStatic(string $n, \Arguments $a) {} }',
    'class A { public function __unserialize(string $n) {} }',
    'class A { public static function __set_state(int $p) {} }',
    'class A { static function __destruct($x) {} }',
    'trait T { public function __toString(): int {} }',
    'class A { function __debugInfo(): int {} }',
    'class A { function __construct(): never {} }',
    'class A { function __set(&$n, $v) {} }',
    'abstract class P { abstract public function __construct(); }
     class A extends P { public function __construct() {} }
     class B extends A { protected function __construct() {} }',
];
foreach ($cases as $i => $code) {
    echo "-- $i\n";
    try {
        eval($code);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
// only the first fatal error is reported; the visibility warning still shows
class W { protected function __get(int $n) {} }
echo "done\n";
