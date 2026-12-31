#[test]
fn bind() {
    super::assert_php(
        super::shared::CLOSURES_BIND,
        b"secret\nsecret\ncallable\n",
        0,
    );
}

#[test]
fn debug_info_statics() {
    super::assert_php(
        r#"<?php
// closure_get_debug_info: declared-but-uninitialized statics are NULL,
// implicit arrow-function captures are absent, by-ref params carry "&".
$f = function ($a, &$b) {
    static $unset;
    static $set = 1;
    static $bound;
    return $a;
};
$outside = 1;
$arrow = fn() => $outside;
$use = function () use (&$outside) {
    static $inner;
};
var_dump($f);
var_dump($arrow);
var_dump($use);
"#,
        r#"object(Closure)#1 (5) {
  ["name"]=>
  string(21) "{closure:/case.php:4}"
  ["file"]=>
  string(9) "/case.php"
  ["line"]=>
  int(4)
  ["static"]=>
  array(3) {
    ["unset"]=>
    NULL
    ["set"]=>
    int(1)
    ["bound"]=>
    NULL
  }
  ["parameter"]=>
  array(2) {
    ["$a"]=>
    string(10) "<required>"
    ["&$b"]=>
    string(10) "<required>"
  }
}
object(Closure)#2 (4) {
  ["name"]=>
  string(22) "{closure:/case.php:11}"
  ["file"]=>
  string(9) "/case.php"
  ["line"]=>
  int(11)
  ["static"]=>
  array(1) {
    ["outside"]=>
    int(1)
  }
}
object(Closure)#3 (4) {
  ["name"]=>
  string(22) "{closure:/case.php:12}"
  ["file"]=>
  string(9) "/case.php"
  ["line"]=>
  int(12)
  ["static"]=>
  array(2) {
    ["outside"]=>
    &int(1)
    ["inner"]=>
    NULL
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fcc_constexpr() {
    super::assert_php(
        super::shared::CLOSURES_FCC_CONSTEXPR,
        r#"string(10) "C::priv(a)"
string(9) "C::pub(b)"
string(10) "P::prot(c)"
string(10) "C::priv(d)"

Deprecated: Calling static trait method FCC\T::tm is deprecated, it should only be called on a class using the trait in /case.php on line 43
object(Closure)#5 (2) {
  ["function"]=>
  string(9) "FCC\T::tm"
  ["parameter"]=>
  array(1) {
    ["$v"]=>
    string(10) "<required>"
  }
}
string(3) "cba"
string(3) "cba"
string(21) "namespace strrev(abc)"
Call to private method FCC\Other::hidden() from global scope
"#.as_bytes(),
        0,
    );
}

#[test]
fn magic_trampoline_closure() {
    super::assert_php(
        r#"<?php
// A closure made from a `__call` trampoline wraps an internal variadic
// wrapper named after the requested method (closures.c:876). First-class
// callable syntax keeps the variadic, so named arguments reach `__call`;
// Closure::fromCallable copies no variadic flag and rejects them.
class Test {
    public function __call($name, $args) { echo $name, ":"; var_export($args); echo "\n"; }
    public static function __callStatic($name, $args) { echo "S", $name, ":"; var_export($args); echo "\n"; }
}
$t = new Test;
$f = $t->foo(...);
$f(1, 2);
$f(a: 1);
$g = Test::bar(...);
$g(m: 2);
$r = new ReflectionFunction($t->foo(...));
echo $r->getName(), " ", $r->getNumberOfParameters(), " ";
var_dump($r->getParameters()[0]->getName(), $r->getParameters()[0]->isVariadic());
$c = Closure::fromCallable([$t, 'baz']);
$c(1, 2);
try { $c(a: 1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump(new ReflectionFunction($c));
$s = Closure::fromCallable('Test::qux');
$s(3);
try { $s(a: 1); } catch (Error $e) { echo $e->getMessage(), "\n"; }
"#,
        r#"foo:array (
  0 => 1,
  1 => 2,
)
foo:array (
  'a' => 1,
)
Sbar:array (
  'm' => 2,
)
foo 1 string(9) "arguments"
bool(true)
baz:array (
  0 => 1,
  1 => 2,
)
Unknown named parameter $a
object(ReflectionFunction)#8 (1) {
  ["name"]=>
  string(3) "baz"
}
Squx:array (
  0 => 3,
)
Unknown named parameter $a
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn static_clone_isolation() {
    super::assert_php(
        r#"<?php
function shared_counter() {
    static $n = 0;
    return ++$n;
}

$first = shared_counter(...);
$second = shared_counter(...);
var_dump($first(), $second(), shared_counter());
$shared_clone = clone $first;
var_dump($shared_clone(), $second());

$seed = 100;
$real = static function () use ($seed) {
    static $n = 0;
    return $seed + ++$n;
};
var_dump($real());
$clone = clone $real;
$bound = $real->bindTo(null);
var_dump($real(), $real(), $clone(), $bound(), $clone(), $bound());

$alias = 10;
$reader = static function () use (&$alias) { return ++$alias; };
$copy = clone $reader;
var_dump($reader(), $copy(), $alias);
"#,
        r#"int(1)
int(2)
int(3)
int(4)
int(5)
int(101)
int(102)
int(103)
int(102)
int(102)
int(103)
int(103)
int(11)
int(12)
int(12)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn static_initializer_reentry() {
    super::assert_php(
        r#"<?php
// The initializer releases the last external owner of the executing closure.
// Its static table must stay alive through initialization and the return.
class StaticReentryValue {
    public string $message = 'initialized';
    public function __destruct() { echo "value released\n"; }
}

function initialize_reentry_value() {
    unset($GLOBALS['callback']);
    gc_collect_cycles();
    return new StaticReentryValue();
}

$callback = function () {
    static $value = initialize_reentry_value();
    return $value->message;
};
$weak = WeakReference::create($callback);
echo $callback(), "\n";
var_dump($weak->get());

// A recursive initializer can finish first; its value must win.
$initializing = false;
function initialize_recursive_static() {
    global $initializing;
    if (!$initializing) {
        $initializing = true;
        echo recursive_static(), "\n";
        return 'outer';
    }
    return 'inner';
}
function recursive_static() {
    static $value = initialize_recursive_static();
    return $value;
}
echo recursive_static(), "\n", recursive_static(), "\n";
"#,
        b"value released\ninitialized\nNULL\ninner\ninner\ninner\n",
        0,
    );
}
