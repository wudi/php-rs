<?php
// zend_resolve_class_name in a class constant: the scope is known even
// though the constant expression is compiled outside the class body.
namespace Foo\Bar {
    class One {
        const Baz = parent::class;
    }
    var_dump(One::Baz);
}
