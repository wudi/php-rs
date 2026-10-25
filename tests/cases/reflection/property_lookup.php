<?php
// ReflectionClass::getProperty honors dynamic props and `Base::$name`;
// getStaticPropertyValue throws when the property is missing
class Base {
    public $foo;
}
class Demo extends Base {}
$r = new ReflectionClass(Demo::class);
echo $r->getProperty('foo')->getName(), "\n";
echo $r->getProperty('Base::$foo')->getDeclaringClass()->getName(), "\n";
$o = new Demo;
$o->dyn = 1;
echo (new ReflectionClass($o))->getProperty('dyn')->isDynamic() ? "dynamic\n" : "not\n";
foreach (['Base::$nope', 'nope', 'Other::$foo'] as $n) {
    try {
        $r->getProperty($n);
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
$rc = new ReflectionClass('stdClass');
try {
    $rc->getStaticPropertyValue('nope');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $rc->setStaticPropertyValue('nope', 1);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
