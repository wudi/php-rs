<?php
// Object/class introspection edge cases: private-method visibility, the
// Z_PARAM_OBJ_OR_CLASS_NAME messages, forward_static_call's late static
// binding, and the docref'd unserialize warning.
class B {
    public function inherit_pub() {}
    private function inherit_priv() {}
}
class C extends B {
    private function priv() {}
}

var_dump(method_exists('C', 'inherit_pub'));
var_dump(method_exists('C', 'inherit_priv'));
var_dump(method_exists(new C(), 'inherit_priv'));
var_dump(method_exists('C', 'priv'));

class A2 {
    const NAME = 'A2';
    public static function test() { echo static::NAME, "\n"; }
}
class B2 extends A2 {
    const NAME = 'B2';
    public static function test() { forward_static_call(['parent', 'test']); }
    public static function test2() { forward_static_call(['self', 'test']); }
}
B2::test();
B2::test2();

foreach ([1, 1.5, true, null] as $v) {
    try {
        get_class_methods($v);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    get_parent_class('NoSuchClass');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// unserialize's docref names the running function
var_dump(@unserialize('a:1:{'));
