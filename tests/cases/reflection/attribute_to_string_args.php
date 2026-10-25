<?php
// ReflectionAttribute::__toString() lists the arguments from their constant
// expressions: a named argument keeps its name, and literals print folded
namespace N;

#[Attribute]
class A { public function __construct(...$a) {} }

class Foo { const BAR = 1; }

#[A(PHP_INT_MAX, 1 + 2, Foo::BAR, [1, PHP_INT_MAX], 'a' . 'b', true, null, 1.5, new Foo, new Foo(1), [1, 2][0], x: 9)]
function f() {}

echo (new \ReflectionFunction('N\f'))->getAttributes()[0];

// `new` in an argument is evaluated on demand, so it does not take an object
// handle until getArguments()/newInstance() asks for one
#[A(null, new Foo)]
class G {}

$ra = (new \ReflectionClass(G::class))->getAttributes()[0];
var_dump(new Foo);
var_dump($ra->getArguments()[1] instanceof Foo);
