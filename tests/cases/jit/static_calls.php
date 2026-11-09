<?php
// A literal `Foo::bar()` static call only compiles when Zend would resolve it
// directly to a plain public static method. Visibility, non-static methods,
// __callStatic fallbacks and magic dispatch must stay in the interpreter so
// the compiled caller deopts and produces byte-identical output (regression:
// magic_methods/bug77339.phpt printed BUG!!! instead of OK).

class S {
    public static function twice($x) { return $x + $x; }
    public static function add($x, $y = 5) { return $x + $y; }
}

class Chain {
    public static function a($x) { return S::twice($x) + S::add($x); }
    public static function b($x) { return Chain::a($x) * 2; }
}

class Foo2 {
    public static function __callStatic($name, $arguments) {
        if ($name === 'get') {
            if (!isset($arguments[0])) {
                var_dump(['getSomeWhat']);
                var_dump($arguments);
                return 'fallback';
            }
        }
        return "OK:$name";
    }
    // From another class scope this protected non-static method is not
    // statically callable: Zend routes `Foo2::get(...)` to __callStatic. A
    // compiled name lookup must NOT resolve it straight to `get`.
    protected function get($key) { echo "BUG!!!\n"; return "BUG"; }
}

class Bar2 {
    public static function callFoo() { return Foo2::get('getSomeWhat'); }
}

// warm up: plain public static calls (and the cross-class chain) compile
$n = 0;
for ($i = 0; $i < 40000; $i++) {
    $n += S::twice($i % 7);
    $n += S::add($i % 5);
    $n += S::add($i % 5, 10);
    $n += Chain::b($i % 3);
}
var_dump($n);

// exact parity for the compiled shapes
foreach ([0, 1, 2, 7, -3] as $x) {
    var_dump(S::twice($x));
    var_dump(S::add($x));
    var_dump(S::add($x, 10));
    var_dump(Chain::a($x));
    var_dump(Chain::b($x));
}

// __callStatic fallback must win over the protected non-static `get`
var_dump(Bar2::callFoo());
var_dump(Foo2::anything(1, 2, 3));

echo "done\n";
