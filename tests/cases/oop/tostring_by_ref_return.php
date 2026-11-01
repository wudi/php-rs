<?php
// zend_std_cast_object_tostring unwraps a reference returned from __toString
// before checking it is a string.
class C {
    private $field = "my string";
    public function &__toString(): string {
        return $this->field;
    }
}
echo new C, "\n";

class D {
    public function __toString(): string {
        return "plain";
    }
}
echo new D, "\n";
