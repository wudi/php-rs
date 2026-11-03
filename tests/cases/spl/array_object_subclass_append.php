<?php
// spl_array_read_dimension_ex: an overridden offsetGet receives an UNDEF
// offset for $ao[], and the write fetch reports the indirect modification.
class B extends ArrayObject {
    public function offsetGet($offset): mixed {
        var_dump(__METHOD__, $offset);
        return 5;
    }
}
$b = new B;
try {
    $b[][5] = 'value';
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($b);
try {
    $r = &$b[];
    var_dump($r);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// an overriding offsetGet with a default sees the default, then the notice
class C extends ArrayObject {
    public function offsetGet($offset = 'default'): mixed {
        var_dump(__METHOD__, $offset);
        return ['x' => 1];
    }
}
$c = new C;
$c[][0] = 1;
var_dump($c);
