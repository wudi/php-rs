<?php
// A virtual (hook-only) property has no backing store: var_dump and the array
// cast skip it, while its get hook still answers normal reads.
class C {
    public int $v {
        get => 42;
    }
    public string $name = 'x';
}
$c = new C();
var_dump($c);
var_dump($c->v);
var_dump((array) $c);
$r = new ReflectionProperty(C::class, 'v');
var_dump($r->isVirtual(), $r->getMangledName());
