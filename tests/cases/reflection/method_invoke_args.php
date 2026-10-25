<?php
// createFromMethodName instantiates the called class; invoke()/invokeArgs()
// run their own argument parsing, so the abstract check comes first
class C {
    public function a() {
        echo "a()\n";
    }
    private static function priv() {
        echo "priv()\n";
    }
}

abstract class AbstractClass {
    abstract public function foo();
}

class MyReflectionMethod extends ReflectionMethod {}

$m = MyReflectionMethod::createFromMethodName('C::a');
var_dump($m instanceof MyReflectionMethod);
echo $m->getDeclaringClass()->getName(), "\n";

abstract class R extends ReflectionMethod {}
try {
    R::createFromMethodName('C::a');
} catch (Throwable $e) {
    echo $e::class, ": ", $e->getMessage(), "\n";
}

$c = new C;
$m = new ReflectionMethod('C', 'a');
$cases = [
    'invokeArgs none' => fn () => $m->invokeArgs(),
    'invokeArgs bool' => fn () => $m->invokeArgs(true),
    'invokeArgs 3' => fn () => $m->invokeArgs($c, [], 3),
    'invokeArgs int2' => fn () => $m->invokeArgs($c, 5),
    'invokeArgs ok' => fn () => $m->invokeArgs($c, []),
    'invoke none' => fn () => $m->invoke(),
    'invoke bool' => fn () => $m->invoke(true),
    'invoke ok' => fn () => $m->invoke($c),
    'invoke null' => fn () => $m->invoke(null),
];
foreach ($cases as $n => $fn) {
    try {
        $fn();
        echo "$n => ok\n";
    } catch (Throwable $e) {
        echo "$n => ", get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$priv = ReflectionMethod::createFromMethodName('C::priv');
var_dump($priv->invoke(null));

$abstract = ReflectionMethod::createFromMethodName('AbstractClass::foo');
foreach ([['invoke', [true]], ['invokeArgs', [$c]], ['invokeArgs', [true]]] as [$meth, $a]) {
    try {
        $abstract->$meth(...$a);
    } catch (ReflectionException $e) {
        var_dump($e->getMessage());
    }
}
