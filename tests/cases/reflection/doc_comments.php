<?php
/** Class doc */
class A
{
    /** const doc */
    const X = 1;
    const Y = 2;
    /** prop doc */
    public $p = 1;
    /** method doc */
    function m()
    {
    }
    #[Deprecated]
    /** after an attribute */
    function n()
    {
    }
}
/** fn doc */
function f()
{
}

$r = new ReflectionClass('A');
var_dump($r->getDocComment());
foreach ($r->getReflectionConstants() as $c) {
    echo $c->getName(), ' => ';
    var_dump($c->getDocComment());
}
foreach ($r->getProperties() as $p) {
    echo $p->getName(), ' => ';
    var_dump($p->getDocComment());
}
var_dump((new ReflectionMethod('A', 'm'))->getDocComment());
var_dump((new ReflectionMethod('A', 'n'))->getDocComment());
var_dump((new ReflectionFunction('f'))->getDocComment());
var_dump((new ReflectionFunction('strlen'))->getDocComment());

// a doc comment does not attach across a real statement
/** not attached */
$x = 1;
function g()
{
}
var_dump((new ReflectionFunction('g'))->getDocComment());

// the scanner slot survives ordinary statements but not `}` or a list element
class P
{
    /** list doc */
    public $a, $b;
    public $c;
}
$r = new ReflectionClass('P');
foreach ($r->getProperties() as $p) {
    echo $p->getName(), ' => ';
    var_dump($p->getDocComment());
}
