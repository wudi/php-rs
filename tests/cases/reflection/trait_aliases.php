<?php
// ReflectionClass::getTraitAliases: alias => "Trait::method"; a bare method
// name aliases the first used trait that declares it; inherited classes and
// traits themselves report none. `Trait::m as x` must parse the method name,
// not the trait name (trait_method_reference).
trait T1 {
    public function m() { return 'T1'; }
    public function n() {}
}
trait T2 {
    public function m() { return 'T2'; }
}
class C {
    use T1, T2 {
        T1::m insteadof T2;
        T2::m as m2;
        n as protected nn;
        T1::n as n3;
    }
}
class D extends C {}
class E { use T1 { m as renamed; } }
var_dump((new ReflectionClass('C'))->getTraitAliases());
var_dump((new ReflectionClass('D'))->getTraitAliases());
var_dump((new ReflectionClass('T1'))->getTraitAliases());
var_dump((new ReflectionClass('E'))->getTraitAliases());
echo (new C)->m(), (new C)->m2(), "\n";
echo implode(",", array_map(fn($m) => $m->getName(), (new ReflectionClass('C'))->getMethods())), "\n";
