<?php
// iterable is the Traversable|array alias in unions, a named type on its own;
// DNF `(A&B)` elements keep their parentheses
class A {}
class B {}
function f1(iterable $x): iterable {}
function f2(iterable|null $x): X|iterable|bool {}
function f3(): (X&Y)|(Z&Traversable)|Countable {}
function f4(): (A&B)|null {}
function f5(): A&B {}
function f6(): ?stdClass {}
function f7(): object|iterable {}
function f8(): ?iterable {}
foreach (['f1', 'f2', 'f3', 'f4', 'f5', 'f6', 'f7', 'f8'] as $f) {
    $rf = new ReflectionFunction($f);
    $t = $rf->getReturnType();
    echo get_class($t), ' ', $t, "\n";
    if ($t instanceof ReflectionNamedType) {
        echo '  name=', $t->getName(), ' null=', var_export($t->allowsNull(), true), "\n";
    }
}
echo (new ReflectionFunction('f1'))->getParameters()[0]->getType(), "\n";
echo (new ReflectionFunction('f2'))->getParameters()[0]->getType(), "\n";
