<?php
// A closure made from a `__call` trampoline wraps an internal variadic
// wrapper named after the requested method (zend_closures.c:876). First-class
// callable syntax keeps the variadic, so named arguments reach `__call`;
// Closure::fromCallable copies no variadic flag and rejects them.
class Test {
    public function __call($name, $args) { echo $name, ":"; var_export($args); echo "\n"; }
    public static function __callStatic($name, $args) { echo "S", $name, ":"; var_export($args); echo "\n"; }
}
$t = new Test;
$f = $t->foo(...);
$f(1, 2);
$f(a: 1);
$g = Test::bar(...);
$g(m: 2);
$r = new ReflectionFunction($t->foo(...));
echo $r->getName(), " ", $r->getNumberOfParameters(), " ";
var_dump($r->getParameters()[0]->getName(), $r->getParameters()[0]->isVariadic());
$c = Closure::fromCallable([$t, 'baz']);
$c(1, 2);
try { $c(a: 1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump(new ReflectionFunction($c));
$s = Closure::fromCallable('Test::qux');
$s(3);
try { $s(a: 1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
