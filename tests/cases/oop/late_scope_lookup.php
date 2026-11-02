<?php
// self/parent/static in a file/eval body or a closure is a run-time lookup
// (zend_is_scope_known is false there), so the error is catchable.
try {
    static::x;
} catch (Error $e) {
    var_dump($e->getMessage());
}
try {
    parent::x;
} catch (Error $e) {
    var_dump($e->getMessage());
}
try {
    self::x;
} catch (Error $e) {
    var_dump($e->getMessage());
}
try {
    new static;
} catch (Error $e) {
    var_dump($e->getMessage());
}
$fn = function () {
    try {
        new stdClass instanceof self;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
};
$fn();
class C {
    const FOO = 1;
    public static function f() {
        eval('var_dump(self::FOO); var_dump(self::class);');
    }
}
C::f();
