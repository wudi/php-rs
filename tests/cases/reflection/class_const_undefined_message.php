<?php
// "Undefined constant" prints the class name as written, so `self::X` says
// `self`; the same message comes out of a class constant's lazy evaluation
class P {}
class B extends P {
    const X = self::UNKNOWN;

    public function f() {
        try {
            self::NOPE;
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
        try {
            parent::NOPE;
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
    }
}

try {
    echo B::X;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

try {
    echo new ReflectionClassConstant('B', 'X');
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
