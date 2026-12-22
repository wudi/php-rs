<?php
$classes = get_declared_classes();
$interfaces = get_declared_interfaces();
new stdClass();
new Exception();
new ArrayObject();
new ReflectionClass(Iterator::class);
var_dump(get_declared_classes() === $classes, get_declared_interfaces() === $interfaces);
class_alias(stdClass::class, 'AliasOfInternal');
class_alias(Iterator::class, 'AliasOfIterator');
var_dump(array_slice(get_declared_classes(), count($classes)));
var_dump(array_slice(get_declared_interfaces(), count($interfaces)));
