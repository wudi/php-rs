<?php
// zend_verify_abstract_class: an anonymous class can never be declared
// abstract, and its interned name is printed up to the NUL suffix
abstract class ParentClass {
    abstract public function f();
}

$o = new class extends ParentClass {};
