<?php
// scoped closures are public; a function without parameters omits the
// `- Parameters` block; dynamic properties print as `<dynamic>`
class C {
    public function make(): Closure {
        return function () {};
    }
}
$r = new ReflectionFunction((new C)->make());
echo $r;
echo new ReflectionFunction('strlen'), "\n";
var_dump($r->getClosureScopeClass()->getName());
$o = (object) ["dyn" => 1];
$p = new ReflectionProperty($o, "dyn");
echo $p;
class D { public $real; }
echo new ReflectionProperty('D', 'real');
