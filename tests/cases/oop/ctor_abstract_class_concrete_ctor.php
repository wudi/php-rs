<?php
// Zend's do_inheritance_check_on_method tests the *prototype method's*
// ZEND_ACC_ABSTRACT flag, not whether its declaring class is abstract.
// A concrete constructor in an abstract class has no prototype, so a
// grandchild may declare a completely different constructor signature.
interface F {}
abstract class A {
    public function __construct(?int $v = 1, bool $d = false, ?F $f = null) {}
}
class B extends A {
    public function __construct($stream, int $v = 1, ?bool $d = null, ?F $f = null) {}
}
class C extends B {
    public function __construct(int $v = 1, ?bool $d = null, ?F $f = null) {}
}
$c = new C(7);
echo "OK\n";
