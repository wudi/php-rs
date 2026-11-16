<?php
interface First {}
interface Second {}
interface Third {}
interface Fourth {}
class_alias(First::class, 'FirstAlias');

class Base implements FirstAlias, Second {}
class Inherited extends Base {}
class Extended extends Base implements Third, Fourth {}
class ExtendedInherited extends Extended {}

foreach ([Base::class, Inherited::class, Extended::class, ExtendedInherited::class] as $class) {
    echo $class, ': ', implode(', ', class_implements($class)), "\n";
}
var_dump(new ExtendedInherited() instanceof FirstAlias);
