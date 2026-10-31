<?php
// A trait's abstract method is a requirement. When an inherited method already
// satisfies it, that inherited method stays and the abstract never reaches the
// class (zend_inheritance.c:2384).
class A {
    protected function test() {
        throw new Exception('unreachable');
    }
}

class B extends A {
    protected function test() {
        echo __METHOD__, "\n";
    }
}

trait T {
    protected abstract function test();
}

class C extends B {
    use T;
}

(new C)->test();

// an unimplemented requirement still makes the class abstract
trait U {
    abstract public function missing();
}
class D extends B {
    use U;
}
