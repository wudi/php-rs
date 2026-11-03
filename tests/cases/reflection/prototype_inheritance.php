<?php
// `prototype` in ReflectionMethod dumps: only a method that comes from a
// parent class gets the interface's prototype; one that entered the class
// from an interface keeps a NULL prototype, and interface inheritance never
// sets one.
interface I
{
    function f();
}
interface J extends I {}
class A
{
    function f() {}
}
class B extends A implements I {}
class X implements I
{
    public function f() {}
}
class Y extends X {}
abstract class Z implements I {}
class W extends Z
{
    public function f() {}
}
foreach ([['J', 'f'], ['B', 'f'], ['Y', 'f'], ['W', 'f'], ['Stringable', '__toString']] as [$c, $m]) {
    $r = new ReflectionMethod($c, $m);
    echo "== $c::$m has=", var_export($r->hasPrototype(), true), "\n", $r, "\n";
}
$r = new ReflectionMethod('ReflectionFunctionAbstract', '__toString');
echo "== ReflectionFunctionAbstract::__toString has=", var_export($r->hasPrototype(), true), "\n";
