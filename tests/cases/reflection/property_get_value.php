<?php
// ReflectionProperty::getValue: too many args on a static property is a
// TypeError, a missing instance is a TypeError naming the argument, and an
// unrelated object is a ReflectionException.
class T {
    public $pub;
    public static $stat = "static property";
    protected $prot = 4;
}
$instance = new T;
$stat = new ReflectionProperty('T', 'stat');
try {
    var_dump($stat->getValue($instance, true));
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump((new ReflectionProperty('T', 'prot'))->getValue($instance));
$pub = new ReflectionProperty('T', 'pub');
class Other {}
try {
    var_dump($pub->getValue(new Other));
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    var_dump($pub->getValue());
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
