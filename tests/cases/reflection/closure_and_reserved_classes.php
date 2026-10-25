<?php
// ReflectionClass does not keep the instance, so `getMethod('__invoke')` on a
// Closure reflects a fresh, empty closure; reserved internal classes report
// Zend's message.
$c1 = function ($v) { return $v; };
$c2 = function ($v) { return $v; };
$m = (new ReflectionClass($c1))->getMethod('__invoke');
echo $m, "\n";
var_dump($m->getNumberOfParameters());
$m = new ReflectionMethod($c1, '__invoke');
var_dump($m->getNumberOfParameters(), $m->invokeArgs($c1, ['hello']), $m->invokeArgs($c2, ['world']));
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
