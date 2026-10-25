<?php
// ReflectionParameter::getClass() resolves self/parent against the function
// scope and throws when they cannot be resolved
$fn1 = function (self $x) {};
try {
    (new ReflectionFunction($fn1))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

$fn2 = function (parent $x) {};
try {
    (new ReflectionFunction($fn2))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

class Test {}
$fn3 = (function (parent $x) {})->bindTo(new Test, Test::class);
try {
    (new ReflectionFunction($fn3))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

function missing(NonExistingClass $na) {}
try {
    (new ReflectionParameter('missing', 'na'))->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

class HasParent extends Test {
    function m(self $a, parent $b) {}
}
$ps = (new ReflectionMethod(HasParent::class, 'm'))->getParameters();
echo $ps[0]->getClass()->name, "\n";
echo $ps[1]->getClass()->name, "\n";

// an untyped parameter allows null
function untyped($x) {}
var_dump((new ReflectionParameter('untyped', 'x'))->allowsNull());
