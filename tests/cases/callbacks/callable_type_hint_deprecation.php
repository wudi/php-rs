<?php
// A callable-typed parameter resolves the value while checking it, which emits
// the self/parent/static deprecation (zend_check_type_slow).
class A {
    public function foo() {}
}
class B extends A {
    public function test() {
        $this->take("self::foo");
        $this->take(["parent", "foo"]);
        $this->take(["B", "static::foo"]);
    }
    public function take(callable $c) {}
}
(new B())->test();
