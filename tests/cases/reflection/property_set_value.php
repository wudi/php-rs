<?php
// ReflectionProperty::setValue: a static property takes one argument (with a
// deprecation) or null + value, coerces to the declared type and writes
// through a bound reference; an instance property is written through
// write_property, so an unrelated object just gets a dynamic property.
class T {
    public $pub;
    public static $stat = "static";
    public static int $typed;
    protected $prot = 4;
}
$p = new ReflectionProperty('T', 'stat');
var_dump($p->getValue());
$p->setValue("NewValue");
var_dump($p->getValue());
$p->setValue(null, "Again");
var_dump($p->getValue());
$t = new ReflectionProperty('T', 'typed');
$t->setValue(null, "24");
var_dump($t->getValue());
try {
    $t->setValue(null, "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($t->getValue());
class Other {}
$o = new Other;
(new ReflectionProperty('T', 'pub'))->setValue($o, "dyn");
var_dump($o->pub);
$prot = new ReflectionProperty('T', 'prot');
$prot->setValue(new T, "NewValue");
var_dump($prot->getValue(new T));
