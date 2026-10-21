<?php
class X
{
    /** X1 doc */
    const X1 = 1;
    const X2 = 2;
    protected const XP = 'p';
    private const XR = 'r';
}
class Y extends X
{
    const Y1 = 10;
    /** Y2 doc */
    const Y2 = 20;
}

$r = new ReflectionClass('Y');
foreach ($r->getReflectionConstants() as $c) {
    echo $c->getName(), ' ', $c->getClass()->getName(), ' ', $c->getModifiers(), ' ';
    var_dump($c->getValue());
}
var_dump($r->hasConstant('X1'), $r->hasConstant('nope'));
$c = $r->getReflectionConstant('Y2');
var_dump($c->getName(), $c->isPublic(), $c->isPrivate());
$c = $r->getReflectionConstant('XP');
var_dump($c->isProtected(), $c->getModifiers());

// defined() honours visibility
var_dump(defined('X::XP'), defined('X::XR'), defined('X::X1'));
class Sub extends X
{
    function t()
    {
        var_dump(defined('X::XP'), defined('X::XR'));
    }
}
(new Sub)->t();
