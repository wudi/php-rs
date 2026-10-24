<?php
// A closure object answers `__invoke` from its own body (the class table has
// no such method); the reflected internal trampoline reports no parameters
// unless the closure body is a user function.
$c = function (int $x) { return $x * 2; };
var_dump($c->__invoke(3));
var_dump(method_exists($c, '__invoke'));
$m = new ReflectionMethod($c, '__invoke');
echo $m, "\n";
try {
    new ReflectionMethod('Closure', '__invoke');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
$f = function () {};
$r = new ReflectionMethod($f, '__invoke');
unset($f);
echo $r, "\n";
