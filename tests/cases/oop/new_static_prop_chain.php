<?php
// `new static::$arr[static::class]()` is Dim(StaticProp(static, arr), index),
// not StaticProp(static, index). The `new_variable` chain base must not treat
// a nested new_variable whose first token is `static` as the T_STATIC keyword.
class C {
    public static array $m = [];
    public static function go() {
        self::$m[self::class] = 'stdClass';
        $a = new self::$m[self::class]();
        var_dump(get_class($a));

        static::$m[static::class] = 'ArrayObject';
        $b = new static::$m[static::class]([1, 2]);
        var_dump(get_class($b), count($b));
    }
}
C::go();

class D extends C {
    public static function go() {
        static::$m[static::class] = 'SplStack';
        $o = new static::$m[static::class]();
        var_dump(get_class($o));
    }
}
D::go();
