<?php
// ReflectionClass::getMethods() on Closure lists the synthetic `__invoke`
// (php_reflection.c:4678), for the bare class and for a closure instance.
$rc = new ReflectionClass(Closure::class);
foreach ($rc->getMethods() as $m) {
    echo $m->name, "\n";
}
echo (string) $rc->getMethod('__invoke');
$m = $rc->getMethod('__invoke');
$m->invoke(function ($w) {
    echo "Hello $w!\n";
}, "World");

$c = function ($w) {
    echo "Again $w\n";
};
foreach ((new ReflectionClass($c))->getMethods(ReflectionMethod::IS_PUBLIC) as $m) {
    if ($m->name == '__invoke') {
        $m->invoke($c, "there");
    }
}
var_dump($rc->hasMethod('__invoke'));
