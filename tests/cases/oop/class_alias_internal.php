<?php
// class_alias() may alias an internal class: the class table entry is a plain
// alias to the existing class (zend_API.c:3626).
var_dump(class_alias('stdclass', 'my_alias'));
$o = new my_alias();
var_dump($o instanceof stdClass);

// a name already taken reports the existing entry's kind and origin
class foo {}
var_dump(class_alias('foo', 'FOO'));
interface iface {}
var_dump(class_alias('iface', 'IFACE'));
