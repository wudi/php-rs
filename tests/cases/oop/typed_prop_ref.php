<?php
class C {
    public int $i;
    public ?string $s;
    public string $str = "x";
}

$c = new C();

// assigning a reference to an uninitialized typed property initializes it
$v = 5;
$c->i = &$v;
var_dump($c->i);
$v = 7;
var_dump($c->i);
var_dump($c->i === $v);

// nullable property may be referenced while uninitialized
$n = null;
$c->s = &$n;
var_dump($c->s);

// the type is enforced on the reference, not just the property
try {
    $n = 42;
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// an initialized property keeps its type through the reference
$w = "y";
$c->str = &$w;
$w = 1;
var_dump($c->str);

class D { public int $i; }
$d = new D();
try {
    $x = 1;
    $d->i = &$x;
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
