<?php
// zend_compile_method_call: a constant method name that is not a string is
// a compile error (unlike a property name, which is converted)
class Cls {
    function __call($name, $arg) {}
}

$cls = new Cls();
$cls->{0}();
