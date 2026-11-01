<?php
// A `__get` that answers a read of an unset typed property must return a
// value the declared type accepts, and a near-miss builtin spelling in a
// signature warns instead of silently naming a class.

class Foo {
    public int $bar;
    public function __get($name) { return "violate"; }
}
$foo = new Foo;
$foo->bar = "1";
unset($foo->bar);
try { var_dump($foo->bar); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

class Ok {
    public int $bar = 1;
    public function __get($name) { return 5; }
}
$ok = new Ok;
unset($ok->bar);
var_dump($ok->bar);

function confusable(integer $x) { return $x; }
function confusable2(double $x) { return $x; }
function confusable3(boolean $x) { return $x; }
function confusable4(resource $x) { return $x; }

// a weakly coercible __get result is converted, not rejected
class Coerce {
    public int $v;
    public function __get($n) { return "42"; }
}
$c2 = new Coerce;
unset($c2->v);
var_dump($c2->v);
