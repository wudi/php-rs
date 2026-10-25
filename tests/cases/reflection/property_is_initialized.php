<?php
// ReflectionProperty::isInitialized: static/declared/dynamic/unset, and the
// declaring-class check that throws ReflectionException for a foreign object
#[AllowDynamicProperties]
class A {
    public static ?string $s;
    public ?int $iv = null;
    public ?int $i;
    private int $p;
}

class B extends A {}

var_dump((new ReflectionProperty(A::class, 's'))->isInitialized());
var_dump((new ReflectionProperty(A::class, 'iv'))->isInitialized(new A));

$a = new A;
var_dump((new ReflectionProperty($a, 'iv'))->isInitialized($a));
var_dump((new ReflectionProperty($a, 'i'))->isInitialized($a));

$a->d = null;
$rp = new ReflectionProperty($a, 'd');
var_dump($rp->isInitialized($a));
unset($a->d);
var_dump($rp->isInitialized($a));

// B inherits $i from A, so $a (an A) satisfies the declaring class
var_dump((new ReflectionProperty('B', 'i'))->isInitialized($a));

try {
    (new ReflectionProperty('B', 'i'))->isInitialized(new stdClass);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

try {
    (new ReflectionProperty('A', 'i'))->isInitialized();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

class WithMagic {
    public $prop;
    public int $intProp;
    public function __isset($name) {
        echo "__isset($name)\n";
        return true;
    }
}

$obj = new WithMagic;
unset($obj->prop);
var_dump((new ReflectionProperty('WithMagic', 'prop'))->isInitialized($obj));
var_dump((new ReflectionProperty('WithMagic', 'intProp'))->isInitialized($obj));
