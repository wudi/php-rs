<?php
// An untyped __toString is compiled as `: string` (zend_compile_params'
// fallback_return_type): falling off the end is "none returned", a wrong
// value is a TypeError, and Reflection reports the implicit `string`.
class A { function __toString() {} }
class B { function __toString() { return 42; } }
class C { function __toString() { return null; } }
class D { function __toString() { return "ok"; } }
class E { function __toString() { return []; } }
foreach (['A', 'B', 'C', 'D', 'E'] as $c) {
    try {
        var_dump((string) new $c);
    } catch (TypeError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
$m = new ReflectionMethod('A', '__toString');
var_dump($m->hasReturnType(), (string) $m->getReturnType());
var_dump(new A instanceof Stringable);
