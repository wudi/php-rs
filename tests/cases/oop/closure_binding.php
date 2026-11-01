<?php
// Closure binding: the dummy scope of an unscoped rebind, closure comparison,
// getCurrent() on a fake closure, an internal scope being refused, the array
// cast, and the synthesized __invoke's diagnostics.

class A { private $x = 0; public function getIncrementor() { return function () { return ++$this->x; }; } }
class B extends A { private $x = 10; }

$ca = (new A)->getIncrementor();
// a scope-less bindTo gives the closure a dummy scope of Closure
$cb = $ca->bindTo(new B);
try { $cb(); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// fake closures compare by the callable they wrap
class Foo { function method() {} function method2() {} public function __call($n, $a) {} }
$foo = new Foo;
var_dump(Closure::fromCallable([$foo, 'method']) == Closure::fromCallable([$foo, 'method']));
var_dump(Closure::fromCallable([$foo, 'method']) == Closure::fromCallable([$foo, 'method2']));
var_dump(Closure::fromCallable('strlen') == Closure::fromCallable('strlen'));

// getCurrent() rejects a fake closure
function plain() { var_dump(Closure::getCurrent()); }
try { plain(...)(); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// an internal class cannot be a scope
try { (function () {})->call(new stdClass); } catch (Error $e) { echo $e->getMessage(), "\n"; }

// (array) on a Closure keeps the object as element 0
$arr = (array) function () {};
var_dump(count($arr), $arr[0] instanceof Closure);

// the synthesized __invoke reports the closure's own name
class TA {} class TB {}
$t = function (TA $a) {};
try { $t->__invoke(new TB); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// an internal function's `iterable` reflects as Traversable|array
$p = (new ReflectionFunction('iterator_to_array'))->getParameters()[0];
var_dump((string) $p->getType(), get_class($p->getType()));
