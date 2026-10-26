<?php
// getStaticPropertyValue()/setStaticPropertyValue() type checks
class Bug {
    private static $untyped;
    private static int $typed1;
    private static int $typed2 = 3;
}

$rc = new ReflectionClass(Bug::class);
var_dump($rc->getStaticPropertyValue('untyped'));
try {
    var_dump($rc->getStaticPropertyValue('typed1'));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($rc->getStaticPropertyValue('typed1', 1));
var_dump($rc->getStaticPropertyValue('typed2'));

class Test {
    public static $x;
    public static int $y = 2;
}
$rc = new ReflectionClass('Test');
try {
    $rc->setStaticPropertyValue("y", "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(Test::$y);
$rc->setStaticPropertyValue("y", "21");
var_dump(Test::$y);

Test::$x =& Test::$y;
try {
    $rc->setStaticPropertyValue("x", "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(Test::$y);
$rc->setStaticPropertyValue("x", "42");
var_dump(Test::$y);

// getStaticProperties() evaluates typed constant ASTs first
class Foo {
    const int CONST1 = C;
    public int $prop1 = Foo::CONST1;
}
define("C", "bar");
try {
    (new ReflectionClass(Foo::class))->getStaticProperties();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
