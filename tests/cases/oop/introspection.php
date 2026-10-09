<?php
class A { public int $x = 1; }
class B extends A { public string $s = "bee"; public function f() { return "B::f"; } }
$b = new B();
echo B::class, "\n", get_class($b), "\n", get_parent_class($b), "\n";
echo method_exists($b, "f") ? "y" : "n", property_exists($b, "s") ? "y" : "n", "\n";
var_dump($b);
