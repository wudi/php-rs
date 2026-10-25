<?php
// ReflectionProperty: mangled names, getModifiers ZEND_ACC bit values,
// isDynamic, virtual/abstract hooked properties, abstract methods are user
class C {
    public $a;
    protected $b;
    private $c;
    public static $s;
    public readonly int $ro;
    public private(set) int $ps;
    public protected(set) int $pts;
    public int $v { get => 1; }
    protected string $h { get => "x"; }
    public string $both { get => $this->both; set => strtolower($value); }
}
abstract class D {
    abstract public function am();
    abstract public int $ab { get; }
}
foreach ((new ReflectionClass('C'))->getProperties() as $p) {
    printf(
        "%s mod=%d mangled=%s dyn=%d def=%d\n",
        $p->getName(),
        $p->getModifiers(),
        addcslashes($p->getMangledName(), "\0..\37"),
        $p->isDynamic(),
        $p->isDefault()
    );
}
foreach ((new ReflectionClass('D'))->getProperties() as $p) {
    printf("%s mod=%d virt=%d abs=%d\n", $p->getName(), $p->getModifiers(), $p->isVirtual(), $p->isAbstract());
}
echo new ReflectionProperty('C', 'v');
echo new ReflectionProperty('C', 'ps');
echo new ReflectionProperty('C', 'ro');
echo new ReflectionProperty('D', 'ab');
echo new ReflectionMethod('D', 'am');
$o = new C;
$o->dyn = 5;
$dp = new ReflectionProperty($o, 'dyn');
printf("%s mod=%d mangled=%s dyn=%d def=%d\n", $dp->getName(), $dp->getModifiers(), $dp->getMangledName(), $dp->isDynamic(), $dp->isDefault());
echo new ReflectionProperty($o, 'dyn');
echo (new ReflectionMethod('D', 'am'))->isUserDefined() ? "user\n" : "internal\n";
try {
    D::am();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
$rc = new ReflectionClass('C');
echo count($rc->getProperties(0)), " ", count($rc->getProperties(ReflectionProperty::IS_PUBLIC)), " ",
    count($rc->getProperties(ReflectionProperty::IS_VIRTUAL)), "\n";
echo implode(",", Reflection::getModifierNames(ReflectionMethod::IS_STATIC | ReflectionMethod::IS_PUBLIC)), "\n";
echo implode(",", Reflection::getModifierNames(ReflectionProperty::IS_VIRTUAL)), "\n";
