<?php
// ReflectionProperty::getDefaultValue/hasDefaultValue: an untyped property
// without a default is NULL, a typed one without a default is deprecated;
// setAccessible() is a no-op (its stub carries #[\Deprecated])
define('FOO', 42);
class T {
    public $foo;
    public $bar = 'baz';
    public static $s1;
    public static $s2 = 1234;
    public int $v1;
    public int $v2 = 1234;
    public ?int $n1;
    public ?int $n2 = null;
    public $ast = 2 * 2;
    public $rt = FOO;
    public function m() {}
}
foreach ((new ReflectionClass('T'))->getProperties() as $p) {
    printf("%s has=%d ", $p->getName(), $p->hasDefaultValue());
    var_dump($p->getDefaultValue());
}
$o = new T;
$o->dyn = null;
$p = new ReflectionProperty($o, 'dyn');
var_dump($p->hasDefaultValue());
var_dump($p->getDefaultValue());
(new ReflectionProperty('T', 'foo'))->setAccessible(true);
(new ReflectionMethod('T', 'm'))->setAccessible(false);
echo "done\n";
