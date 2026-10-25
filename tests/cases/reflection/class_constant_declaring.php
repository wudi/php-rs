<?php
// ReflectionClassConstant reports the declaring class, not the reflected one
class Foo
{
    const FOO = 'foo';
}
class Bar extends Foo
{
}

$c = new ReflectionClassConstant(Bar::class, 'FOO');
var_dump($c->class);
var_dump($c->getDeclaringClass()->getName());
var_dump((string) $c);
foreach ((new ReflectionClass(Bar::class))->getReflectionConstants() as $k) {
    var_dump($k->class);
    var_dump((string) $k);
}

// hasProperty() sees a dynamic property of the reflected instance
class Base
{
    private mixed $shadow;
    private mixed $onlyBase;
}
#[AllowDynamicProperties]
class Child extends Base
{
}
$o = new Child();
$o->shadow = true;
$o->noShadow = true;
$r = new ReflectionObject($o);
var_dump($r->hasProperty('shadow'), $r->hasProperty('noShadow'), $r->hasProperty('onlyBase'));
var_dump($r->getProperty('shadow')->getDeclaringClass()->getName());

// newInstance marks a throwing constructor failed: no destructor
class Boom
{
    public function __construct()
    {
        throw new Exception('boom');
    }
    public function __destruct()
    {
        echo "__destruct\n";
    }
}
try {
    (new ReflectionClass('Boom'))->newInstance();
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
