<?php
// A signature naming a class declared later must not bind at compile time, or
// the child's covariant override is rejected.
class Foo {
    public static function test(): A {
        return new A;
    }
}

class Bar extends Foo {
    public static function test(): B {
        return new B;
    }
}

class A {
}

class B extends A {
}

echo get_class(Bar::test()), "\n";

// typed class constants whose object values are defined after the classes
class S implements Stringable {
    public function __toString() {
        return "";
    }
}

class Z extends S {
}

class CA {
    public const object CONST1 = S;
    public const S CONST2 = S;
}

class CB extends CA {
    public const S CONST1 = Z;
    public const Z CONST2 = Z;
}

define("S", new S());
define("Z", new Z());

var_dump(CB::CONST1, CB::CONST2);
