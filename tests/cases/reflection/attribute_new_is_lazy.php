<?php
// A `new` inside an attribute argument allocates nothing until the attribute
// is asked for its arguments, so object handles keep Zend's numbering
#[Attribute]
class MyAttribute {
    public function __construct(public $x, public $y) {}
}

#[MyAttribute(null, new stdClass)]
class Test1 {}

$rc = new ReflectionClass(Test1::class);
$ra = $rc->getAttributes()[0];
$args1 = $ra->getArguments();
$obj1 = $ra->newInstance();
var_dump($args1, $obj1);

// fresh instances each time
$args2 = $ra->getArguments();
$obj2 = $ra->newInstance();
var_dump($args1[1] !== $args2[1]);
var_dump($obj1->y !== $obj2->y);

#[MyAttribute(y: new stdClass, x: null)]
class Test2 {}

$ra = (new ReflectionClass(Test2::class))->getAttributes()[0];
var_dump($ra->getArguments(), $ra->newInstance());
