<?php
// ReflectionClass::newInstance*: non-public ctor, no ctor + args, and the
// internal-final-with-create_object refusal in newInstanceWithoutConstructor
class A {
    public function __construct($x = 1) { $this->x = $x; }
}
class B {
    private function __construct() {}
}
class C {}
abstract class D {}
interface I {}
trait T {}
enum E { case X; }
foreach ([['A', [5]], ['A', []], ['B', []], ['C', []], ['C', [1]]] as [$c, $args]) {
    try {
        $o = (new ReflectionClass($c))->newInstanceArgs($args);
        echo $c, ' ', get_class($o), ' ', $o->x ?? '-', "\n";
    } catch (Throwable $e) {
        echo $c, ' ', get_class($e), ': ', $e->getMessage(), "\n";
    }
}
var_dump((new ReflectionClass('A'))->newInstance(7)->x);
foreach (['D', 'I', 'T', 'E', 'Generator', 'WeakMap', 'Closure', 'DateTime', 'stdClass'] as $c) {
    try {
        echo $c, ' ', get_class((new ReflectionClass($c))->newInstanceWithoutConstructor()), "\n";
    } catch (Throwable $e) {
        echo $c, ' ', get_class($e), ': ', $e->getMessage(), "\n";
    }
}
