<?php
// ReflectionParameter::__toString() exports the constant expression like
// zend_ast_export: resolved class names get a leading `\`, `new` keeps its
// `()`, and the folded form of literals is printed
namespace N;

class Foo { const BAR = 1; }

function test(
    $p1 = new stdClass,
    $p2 = new SomeClass(new With, some: new Parameters),
    $c1 = Foo::BAR,
    $c2 = \Foo::BAR,
    $c3 = PHP_INT_MAX,
    $c4 = \PHP_INT_MAX,
    $c5 = 1 + 2,
    $c6 = true ? 1 : 2,
    $c7 = [1 + 2 => 'a'],
    $c8 = 'a' . 'b',
    $c9 = ~5,
    $c10 = [1, 2][0],
    $c11 = !true,
    $c12 = (int) '5',
    $c13 = new namespace\Q,
    $c14 = namespace\Q::C
) {}

foreach ((new \ReflectionFunction('N\test'))->getParameters() as $p) {
    echo $p, "\n";
}
