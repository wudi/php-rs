<?php
// getStaticVariables() reports a static's declared value before the function
// has run: a foldable initializer folds, anything needing run time is NULL
const LATER = 7;

class Foo { const A = 0; }

function f() {
    static $a = 1 + 2,
           $b = [1],
           $c = PHP_INT_MAX,
           $d = new stdClass,
           $e = LATER,
           $f = [LATER],
           $g;
}

function g() {
    static $a = array(self::A => 'a');
}

class Test {
    const A = 0;
    public function m() {
        static $a = array(self::A => 'a');
    }
}

var_dump((new ReflectionFunction('f'))->getStaticVariables());
print_r((new ReflectionMethod(Test::class, 'm'))->getStaticVariables());
