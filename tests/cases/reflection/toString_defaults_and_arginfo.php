<?php
// `format_default_value` for property defaults (arrays, objects, enum cases),
// and `_function_parameter_string` returning early when `arg_info` is NULL.
enum E { case Bar; }
class Foo {
    public stdClass $a = new stdClass;
    public E $e = E::Bar;
    public array $arr = ['k' => [1, 2], 3];
    private function privateMethod() {}
}
class Child extends Foo {
    private function privateMethod() {}
}
echo new ReflectionClass('Foo'), new ReflectionClass('Child');
function noparams() {}
echo new ReflectionFunction('noparams');
echo (new ReflectionClass('Child'))->getMethod('privateMethod');
