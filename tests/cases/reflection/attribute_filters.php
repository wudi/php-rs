<?php
// getAttributes() name/IS_INSTANCEOF filtering and newInstance() target checks
#[Attribute(Attribute::TARGET_FUNCTION)]
class F {}

#[Attribute(Attribute::TARGET_METHOD)]
class M {}

interface I {}
#[Attribute(Attribute::TARGET_ALL)]
class Sub implements I {}

class C {
    #[F]
    #[M]
    public function m() {}
}

#[F]
#[M]
#[Sub]
function f() {}

$r = new ReflectionFunction('f');
var_dump(count($r->getAttributes()));
var_dump(count($r->getAttributes('F')));
var_dump(count($r->getAttributes('f')));
var_dump(count($r->getAttributes('Nope')));
var_dump(count($r->getAttributes(I::class, ReflectionAttribute::IS_INSTANCEOF)));
var_dump(count($r->getAttributes('F', 1)));

try {
    $r->getAttributes('F', 4);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

$rm = new ReflectionMethod(C::class, 'm');
var_dump(count($rm->getAttributes('M')));
var_dump(count($rm->getAttributes(I::class, ReflectionAttribute::IS_INSTANCEOF)));

function test(string $attributeClass, $value) {
    try {
        var_dump((new ReflectionFunction($value))->getAttributes($attributeClass)[0]->newInstance());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

$m = [new C(), 'm'](...);
$fn = f(...);

test(F::class, $fn);
test(M::class, $fn);
test(F::class, $m);
test(M::class, $m);
