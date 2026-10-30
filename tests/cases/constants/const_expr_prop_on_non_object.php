<?php
// Reading a property off a non-object inside a constant expression warns and
// yields null; only a non-enum object is fatal (zend_ast.c:1202).
const A = __FILE__->foo;
var_dump(A);

const B = "str"->bar;
var_dump(B);

try {
    eval('class NotEnum { public $x = 1; } const C = (new NotEnum)->x;');
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
