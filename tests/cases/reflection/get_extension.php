<?php
// ReflectionClass::getExtension / ReflectionFunctionAbstract::getExtension:
// only internal entities with a module yield a ReflectionExtension, user
// entities and internal entities outside any module return NULL.
$e = (new ReflectionClass('stdClass'))->getExtension();
var_dump(get_class($e), $e->getName());
var_dump(get_class((new ReflectionFunction('sort'))->getExtension()));
var_dump((new ReflectionMethod('ReflectionClass', 'getName'))->getExtension()->getName());
class UserC
{
    function f() {}
}
function userFn() {}
var_dump((new ReflectionClass('UserC'))->getExtension());
var_dump((new ReflectionFunction('userFn'))->getExtension());
var_dump((new ReflectionMethod('UserC', 'f'))->getExtension());
