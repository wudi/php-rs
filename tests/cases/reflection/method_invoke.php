<?php
// ReflectionMethod::invoke/invokeArgs: the args array is argument #2, the
// object is #1, and a private/static method is callable through reflection
class T {
    private static function priv() { return 'priv'; }
    public function foo($a = 1) { return "foo($a)"; }
    public static function stat() { return 'stat'; }
}
$t = new T();
$m = new ReflectionMethod($t, 'foo');
var_dump($m->invokeArgs($t, [5]));
var_dump($m->invoke($t, 7));
var_dump(ReflectionMethod::createFromMethodName('T::priv')->invoke(null));
var_dump(ReflectionMethod::createFromMethodName('T::stat')->invokeArgs(null, []));
try {
    $m->invokeArgs(new stdClass(), []);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
