<?php
// A trait's abstract method is a requirement the method that ends up in the
// class must satisfy: its signature (`zend_add_trait_method`), and an inherited
// method counts as an implementation. `self` in the trait resolves to the using
// class for the check and for the message.
trait Types {
    abstract public function f(int $a, string $b);
}
class BadTypes {
    use Types;
    public function f(array $a, object $b) {}
}

trait Staticness {
    abstract public static function g(int $a);
}
class BadStatic {
    use Staticness;
    public function g(int $a) {}
}

trait SelfType {
    abstract private function h(self $x): self;
}
class BadSelf {
    use SelfType;
    private function h(int $x): int {}
}

trait Params {
    abstract public function k(int $a);
}
class BadParams {
    use Params;
    public function k(int $a, int $b = 0) {}
}
