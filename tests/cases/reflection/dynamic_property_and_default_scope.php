<?php
// A dynamic property has no property_info: `prop_get_flags` reports PUBLIC and
// `getValue` reads it by name from the reflected instance. A parameter default
// naming a constant resolves in the declaring function's class scope.
$o = new stdClass;
$o->prop = 'v';
$p = (new ReflectionObject($o))->getProperties()[0];
var_dump($p->isPublic(), $p->isStatic(), $p->isPrivate(), $p->isProtected());
var_dump($p->isDefault(), $p->getModifiers());
var_dump($p->getValue($o));
class Baz {
    const B = 3;
}
class Foo {
    const X = 1;
    public function x($a = self::X, $b = Baz::B) {}
}
foreach ((new ReflectionMethod('Foo', 'x'))->getParameters() as $q) {
    echo $q->getName(), '=', $q->getDefaultValue(), ' ', $q->getDefaultValueConstantName(), "\n";
}
