<?php
// `return null;` in a void method gets the "return;" suggestion
// (zend_emit_return_type_check).
class Foo {
    public function bar(): void {
        return null;
    }
}
