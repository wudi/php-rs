<?php
// ReflectionProperty hooks: getHooks/getHook/hasHook return the hook
// functions as ReflectionMethod objects named `$prop::get`/`$prop::set`;
// getValue/setValue go through the hooks while getRawValue/setRawValue
// bypass them; a virtual property has no backing store.
class Test {
    public $plain;
    public $both { get {} set {} }
    public $getOnly { get {} }
    public $backed { get { return $this->backed; } set { $this->backed = $value; } }
    public $virtual { get => 42; }
}
$r = new ReflectionClass('Test');
foreach ($r->getProperties() as $p) {
    printf("%s hooks=%d virtual=%d hasDefault=%d\n",
        $p->getName(), $p->hasHooks(), $p->isVirtual(), $p->hasDefaultValue());
    foreach ($p->getHooks() as $kind => $m) {
        printf("  %s %s::%s\n", $kind, $m->getDeclaringClass()->getName(), $m->getName());
    }
    var_dump($p->hasHook(PropertyHookType::Get));
}
$o = new Test;
$both = new ReflectionProperty('Test', 'both');
$both->setValue($o, 7);
$backed = new ReflectionProperty('Test', 'backed');
$backed->setRawValue($o, 9);
var_dump($backed->getRawValue($o));
$virtual = new ReflectionProperty('Test', 'virtual');
try {
    $virtual->setRawValue($o, 1);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $virtual->setRawValueWithoutLazyInitialization($o, 1);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
$get = $both->getHook(PropertyHookType::Get);
var_dump($get instanceof ReflectionMethod, $get->getName());
var_dump($both->getHook(PropertyHookType::Set) instanceof ReflectionMethod);
