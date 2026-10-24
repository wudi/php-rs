<?php
// ReflectionClass(Closure instance) keeps the instance, so `__invoke` resolves
// to the closure itself; reserved internal classes report Zend's message.
$c1 = function ($v) { return $v; };
$c2 = function ($v) { return $v; };
$m = (new ReflectionClass($c1))->getMethod('__invoke');
var_dump($m->invokeArgs($c1, ['hello']), $m->invokeArgs($c2, ['world']));
foreach (['Closure', 'Generator'] as $cls) {
    try {
        new $cls;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    (new ReflectionClass('Generator'))->newInstanceWithoutConstructor();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
