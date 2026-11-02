<?php
// Zend's `new stdClass instanceof self` throw happens at run time; a constant
// instanceof operand is a compile-time false instead of an error.
var_dump("abc" instanceof stdClass);
try {
    new stdClass instanceof self;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
$fn = function () {
    try {
        new stdClass instanceof parent;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
};
$fn();
class A {}
$o = new A();
var_dump($o instanceof A, $o instanceof ('A'));
