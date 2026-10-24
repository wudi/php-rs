<?php
// A parent's private property is not reachable through the child class, and a
// child's private property shadows the parent's in the mangled name.
class ParentClass {
    public $public = 'parent_public';
    private $private = 'parent_private';
    private $parentOnly = 'parent_only_private';
}
class ChildClass extends ParentClass {
    private $private = 'child_private';
}
$r = new ReflectionProperty('ChildClass', 'private');
echo $r->getMangledName(), "\n";
foreach (['parentOnly'] as $p) {
    try {
        new ReflectionProperty('ChildClass', $p);
        echo "ERROR: should have failed\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        new ReflectionProperty(new ChildClass(), $p);
        echo "ERROR: should have failed\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(array_key_exists($r->getMangledName(), (array) new ChildClass()));
