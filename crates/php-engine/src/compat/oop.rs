#[test]
fn adjacent_property_writes() {
    super::assert_php(
        super::shared::OOP_ADJACENT_PROPERTY_WRITES,
        r#"drop 4 2
int(-1)
int(4)
string(5) "after"
int(3)
Cannot assign string to property WriteRun::$b of type int
int(5)
int(4)
string(5) "after"
int(3)
int(6)
NULL
int(5)
int(6)
int(7)
bool(false)
int(6)
int(0)
int(0)
NULL
int(7)
int(8)
int(1)
int(1)
NULL
int(7)
int(8)
int(2)
int(2)
NULL
int(7)
int(8)
int(3)
int(3)
NULL
int(7)
int(8)
hook 4 4
int(4)
int(5)
NULL
int(7)
int(8)
hook 5 5
int(5)
int(6)
NULL
int(7)
int(8)
int(6)
int(6)
NULL
int(7)
int(8)
string(3) "pad"
int(5)
int(5)
int(5)
int(5)
int(2)
int(2)
Cannot modify private(set) property RestrictedRun::$b from global scope
int(3)
int(2)
int(2)
Undefined variable $value 2 1 1
stop
int(2)
NULL
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn anon_class_abstract_method() {
    super::assert_php(
        r#"<?php
// verify_abstract_class: an anonymous class can never be declared
// abstract, and its interned name is printed up to the NUL suffix
abstract class ParentClass {
    abstract public function f();
}

$o = new class extends ParentClass {};
"#,
        r#"
Fatal error: Class ParentClass@anonymous must implement 1 abstract method (ParentClass::f) in /case.php on line 8
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn assign_ref_call_result() {
    super::assert_php(
        r#"<?php
// Assigning the by-value result of a call to a reference: the target is
// assigned through (notice), it does not become a reference to the result.
function bar_global() {
    static $n = 0;
    return 'bar:' . ++$n;
}
function bar_static() {
    static $bar_value;
    if (!isset($bar_value)) {
        $bar_value = &bar_global();
    }
    return $bar_value;
}
var_dump(bar_static());
var_dump(bar_static());

// A by-reference return does bind the reference.
function &by_ref() {
    static $v = "ref";
    return $v;
}
$r = &by_ref();
var_dump($r);
$r = "changed";
var_dump(by_ref());
"#,
        r#"
Notice: Only variables should be assigned by reference in /case.php on line 11
string(5) "bar:1"
string(5) "bar:1"
string(3) "ref"
string(7) "changed"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn assign_ref_overloaded_prop() {
    super::assert_php(
        r#"<?php
// $o->p =& $r on a magic/hooked property: the getter runs first, then the
// engine refuses to bind its value (execute.c:3678).
class Magic {
    public $data = [];
    public function __get($n) {
        echo "get $n\n";
        return $this->data[$n] ?? null;
    }
    public function __set($n, $v) {
        $this->data[$n] = $v;
    }
}
$m = new Magic;
$m->x = 1;
try {
    $m->x =& $r;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

class Hooked {
    public $p {
        &get {
            echo "hook get\n";
            return $this->p;
        }
    }
}
$h = new Hooked;
$h->p = 7;
try {
    $h->p =& $r;
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// a plain slot still binds
class Plain {
    public $v = 1;
}
$p = new Plain;
$p->v =& $r;
$r = 9;
var_dump($p->v);

// the element case keeps its own message
class Box {
    public $arr = [1];
}
$b = new Box;
try {
    $b->arr[0] =& $r;
    echo "ok\n";
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
"#,
        r#"get x

Notice: Indirect modification of overloaded property Magic::$x has no effect in /case.php on line 17
Error: Cannot assign by reference to overloaded object
hook get
Error: Cannot assign by reference to overloaded object
int(9)
ok
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn asymmetric_visibility() {
    super::assert_php(
        r#"<?php
class Wallet {
    public private(set) int $balance = 100;
    public function withdraw(int $amt): int {
        $this->balance -= $amt;
        return $this->balance;
    }
}
$w = new Wallet();
echo $w->balance, "\n";
echo $w->withdraw(30), "\n";
try { $w->balance = 999; } catch (Error $e) { echo "write blocked\n"; }
class Doc {
    public protected(set) string $title = "t";
    public function setTitle(string $t): void { $this->title = $t; }
}
$d = new Doc();
echo $d->title, "|", $d->setTitle("T"), $d->title, "\n";
"#,
        b"100\n70\nwrite blocked\nt|T\n",
        0,
    );
}

#[test]
fn borrowed_array_property_consumers() {
    super::assert_php(
        super::shared::OOP_BORROWED_ARRAY_PROPERTY_CONSUMERS,
        r#"bool(true)
int(4)
bool(false)
bool(true)
bool(true)
int(4)
bool(false)
bool(true)
bool(false)
int(4)
bool(false)
bool(true)
bool(true)
int(4)
bool(true)
bool(false)
bool(true)
int(4)
bool(true)
bool(false)
bool(true)
int(4)
bool(true)
bool(true)
bool(true)
int(4)
bool(true)
bool(false)
Using null as the key parameter for array_key_exists() is deprecated, use an empty string instead
bool(true)
bool(true)
bool(true)
int(1)
bool(true)
bool(true)
int(1)
bool(true)
bool(false)
array_key_exists(): Argument #2 ($array) must be of type array, ArrayObject given
hook
hook
hook
hook
bool(true)
int(1)
bool(false)
bool(true)
get items
get items
isset items
get items
isset items
get items
bool(true)
int(1)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn borrowed_string_property_consumers() {
    super::assert_php(
        super::shared::OOP_BORROWED_STRING_PROPERTY_CONSUMERS,
        r#"bool(true)
bool(true)
bool(true)
bool(false)
int(3)
bool(true)
bool(false)
int(3)
bool(true)
bool(false)
int(3)
bool(false)
bool(true)
int(9)
bool(true)
bool(true)
int(2)
bool(false)
bool(true)
int(2)
strlen(): Argument #1 ($string) must be of type string, array given
hook
hook
hook
bool(true)
bool(false)
int(3)
magic text
magic text
magic text
bool(true)
bool(false)
int(3)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_result_write_context() {
    super::assert_php(
        r#"<?php
// get_call_op: an internal call's result is a TMP, not writable.
strlen("foo")[0] = 1;
"#,
        r#"
Fatal error: Cannot use result of built-in function in write context in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn cached_integer_property_reads() {
    super::assert_php(
        super::shared::OOP_CACHED_INTEGER_PROPERTY_READS,
        r#"int(17)
int(7)
int(4)
int(144)
int(1)
int(24)
int(0)
bool(true)
int(144)
int(0)
int(27)
int(-3)
bool(false)
int(144)
int(-1)
int(15)
int(9)
int(0)
int(144)
int(1)
float(26.5)
float(9.223372036854776E+18)
float(8.507059173023462E+37)
float(-9.223372036854776E+18)
int(12)
bool(true)
int(12)
bool(false)
float(5.5)
int(-1)
array(2) {
  ["left"]=>
  string(5) "value"
  ["property"]=>
  string(5) "value"
}
get value
get value
get value
get value
int(14)
int(10)
int(144)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn cached_property_references() {
    super::assert_php(
        super::shared::OOP_CACHED_PROPERTY_REFERENCES,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
drop ["new"]
string(7) "changed"
drop ["new"]
caught drop
string(7) "changed"
drop ["new"]
string(7) "changed"
int(21)
int(21)
int(22)
int(22)
Cannot assign string to reference held by property IntBox::$item of type int
int(22)
int(22)
Cannot assign array to reference held by property IntBox::$item of type int
int(22)
int(22)
int(23)
int(23)
string(8) "separate"
int(23)
int(0)
int(0)
int(1)
int(1)
int(2)
int(2)
int(3)
int(3)
int(4)
int(4)
int(5)
int(5)
int(6)
int(6)
int(7)
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_alias_internal() {
    super::assert_php(
        r#"<?php
// class_alias() may alias an internal class: the class table entry is a plain
// alias to the existing class (API.c:3626).
var_dump(class_alias('stdclass', 'my_alias'));
$o = new my_alias();
var_dump($o instanceof stdClass);

// a name already taken reports the existing entry's kind and origin
class foo {}
var_dump(class_alias('foo', 'FOO'));
interface iface {}
var_dump(class_alias('iface', 'IFACE'));
"#,
        r#"bool(true)
bool(true)

Warning: Cannot redeclare class FOO (previously declared in /case.php:9) in /case.php on line 10
bool(false)

Warning: Cannot redeclare interface IFACE (previously declared in /case.php:11) in /case.php on line 12
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn class_const_dynamic_class_name() {
    super::assert_php(
        r#"<?php
// eval_const_expr folds a constant class expression; a non-string
// constant is rejected before the member name is even considered
const B = []::{A};
"#,
        r#"
Fatal error: Class name must be a valid object or a string in /case.php on line 4
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn class_const_parent_const_ref() {
    super::assert_php(
        r#"<?php
// unlike `parent::class`, a `parent::CONST` reference in a constant
// expression stays unresolved and raises a catchable Error at run time
class A {
    const B = parent::C;
}

try {
    A::B;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        b"Cannot access \"parent\" when current class scope has no parent\n",
        0,
    );
}

#[test]
fn class_const_parent_no_parent() {
    super::assert_php(
        r#"<?php
// resolve_class_name in a class constant: the scope is known even
// though the constant expression is compiled outside the class body.
namespace Foo\Bar {
    class One {
        const Baz = parent::class;
    }
    var_dump(One::Baz);
}
"#,
        r#"
Fatal error: Cannot use "parent" when current class scope has no parent in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn class_constant_strings() {
    super::assert_php(
        super::shared::OOP_CLASS_CONSTANT_STRINGS,
        r#"string(4) "blue" interned
string(9) "blue red!" interned
string(0) "" interned
string(4) "blue" interned
string(4) "00ff"
Constant ConstantStrings::LABEL is deprecated
Constant ConstantStrings::LATE is deprecated
string(2) "ab"
string(4) "yyyc"
Constant ConstantStrings::LATE is deprecated
string(2) "ab"
string(4) "yyyc"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_name_on_expression() {
    super::assert_php(
        r#"<?php
// compile_binary_op folds constant operands, so `::class` on the
// result is the compile-time "Cannot use \"::class\" on <type>" error.
(1+1)::class;
"#,
        b"\nFatal error: Cannot use \"::class\" on int in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn clone_with() {
    super::assert_php(
        r#"<?php
class M {
    public function __construct(public int $c) {}
    public function dup(int $x): M { return clone($this, ["c" => $this->c + $x]); }
}
$m = new M(10);
echo $m->dup(5)->c, "|";
$n = clone($m, ["c" => 99]);
echo $n->c, "|", $m->c, "\n";
try { clone($m, ["z" => 1]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
$w = clone($m);
echo $w->c, "\n";
"#,
        b"15|99|10\n\nDeprecated: Creation of dynamic property M::$z is deprecated in /case.php on line 10\n10\n",
        0,
    );
}

#[test]
fn clone_with_visibility() {
    super::assert_php(
        r#"<?php
class P {
    public $a = "default";
    protected $b = "default";
    private $c = "default";
    public private(set) string $d = "default";
}
$p = new P();
var_dump(clone($p, ["a" => "A1"]));
try { clone($p, ["b" => "x"]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), PHP_EOL; }
try { clone($p, ["d" => "x"]); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), PHP_EOL; }
"#,
        r#"object(P)#2 (4) {
  ["a"]=>
  string(2) "A1"
  ["b":protected]=>
  string(7) "default"
  ["c":"P":private]=>
  string(7) "default"
  ["d"]=>
  string(7) "default"
}
Error: Cannot access protected property P::$b
Error: Cannot modify private(set) property P::$d from global scope
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_binding() {
    super::assert_php(
        super::shared::OOP_CLOSURE_BINDING,
        r#"bool(true)
bool(false)
bool(true)
Current function is not a closure

Warning: Cannot bind closure to scope of internal class stdClass, this will be an error in PHP 9 in /case.php on line 26
int(1)
bool(true)
{closure:/case.php:34}(): Argument #1 ($a) must be of type TA, TB given
string(17) "Traversable|array"
string(19) "ReflectionUnionType"
"#.as_bytes(),
        0,
    );
}

#[test]
fn closure_rebinding() {
    super::assert_php(
        r#"<?php
// Rebinding validation (valid_closure_binding), fromCallable's own
// diagnostics, fake-closure static variables, and attribute closures' names.

function freefn($a) {}
class Cls {
    public function method() {}
    public static function staticMethod($a) {}
}
class ClsChild extends Cls {}

set_error_handler(function ($no, $str) { echo $str, "\n"; return true; });

// a fake closure from a function keeps that function's (absent) scope
$f = (new ReflectionFunction('freefn'))->getClosure();
var_dump($f->bindTo(null, 'Cls'));
var_dump($f->bindTo(new Cls, 'Cls'));

// unbinding $this from a method is refused
$m = (new ReflectionMethod('Cls', 'method'))->getClosure(new Cls);
var_dump($m->bindTo(null, 'Cls'));

// a static method's closure has no $this to unbind
$s = (new ReflectionMethod('Cls', 'staticMethod'))->getClosure();
var_dump($s->bindTo(null, null));
var_dump($s->bindTo(new Cls, null));

// a scalar's closure can be rebound to an object with no scope
$len = (new ReflectionFunction('strlen'))->getClosure();
$bound = $len->bindTo(new Cls, null);
var_dump($bound('abc'));
restore_error_handler();

// already bound, then unbound: the scope resets
$c = function () { return $this->x ?? 'no this'; };
$d = $c->bindTo(new Cls);
var_dump($d->bindTo(new Cls, null) instanceof Closure);

// a fake closure shares the source function's static table, a real one copies
function counter() { static $i = 0; return ++$i; }
$fc = counter(...);
var_dump($fc(), $fc(), counter());
var_dump((new ReflectionFunction($fc))->getStaticVariables());

// a static variable with a literal initializer is in the table before the
// closure ever runs
$g = function () { static $n = []; static $i = 1; $i *= 2; $n[] = $i; return $n; };
var_dump((new ReflectionFunction($g))->getStaticVariables());
$g();
var_dump((new ReflectionFunction($g))->getStaticVariables());

// fromCallable reports its own failure text, not ZPP's callback message
foreach (['nosuchfn', 1, [1, 2], ['Cls', 'method'], ['Cls', 'nope']] as $bad) {
    try { Closure::fromCallable($bad); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}

// array_splice's replacement is convert_to_array'd, so a Closure is element 0
$items = range(1, 5);
array_splice($items, 0, 4, function () {});
var_dump(count($items), $items[0] instanceof Closure, $items[1]);

// an attribute's closure argument is named after the declaration
#[Attr(static function ($foo) { echo $foo; })]
function attributed() {}
echo (new ReflectionFunction('attributed'))->getAttributes()[0], "\n";
"#,
        r#"Cannot rebind scope of closure created from function, this will be an error in PHP 9
NULL
Cannot rebind scope of closure created from function, this will be an error in PHP 9
NULL
Cannot unbind $this of method, this will be an error in PHP 9
NULL
Cannot rebind scope of closure created from method, this will be an error in PHP 9
NULL
Cannot bind an instance to a static closure, this will be an error in PHP 9
NULL
int(3)
bool(true)
int(1)
int(2)
int(3)
array(1) {
  ["i"]=>
  int(3)
}
array(2) {
  ["n"]=>
  array(0) {
  }
  ["i"]=>
  int(1)
}
array(2) {
  ["n"]=>
  array(1) {
    [0]=>
    int(2)
  }
  ["i"]=>
  int(2)
}
Failed to create closure from callable: function "nosuchfn" not found or invalid function name
Failed to create closure from callable: no array or string given
Failed to create closure from callable: first array member is not a valid class name or object
Failed to create closure from callable: non-static method Cls::method() cannot be called statically
Failed to create closure from callable: class Cls does not have a method "nope"
int(2)
bool(true)
int(5)
Attribute [ Attr ] {
  - Arguments [1] {
    Argument #0 [ Closure({closure:attributed():63}) ]
  }
}

"#
        .as_bytes(),
        0,
    );
}

#[test]
fn constructor_entry() {
    super::assert_php(
        super::shared::OOP_CONSTRUCTOR_ENTRY,
        r#"array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "first"
  [3]=>
  int(1)
  [4]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    int(1)
  }
}
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(9) "EntryBase"
  [2]=>
  string(7) "default"
  [3]=>
  int(5)
  [4]=>
  array(1) {
    [0]=>
    string(7) "default"
  }
}
drop extra
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "extra"
  [3]=>
  int(1)
  [4]=>
  array(3) {
    [0]=>
    string(5) "extra"
    [1]=>
    int(1)
    [2]=>
    int(42)
  }
}
drop named
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "named"
  [3]=>
  int(1)
  [4]=>
  array(2) {
    [0]=>
    string(5) "named"
    [1]=>
    int(1)
  }
}
drop unpacked
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(8) "unpacked"
  [3]=>
  int(1)
  [4]=>
  array(2) {
    [0]=>
    string(8) "unpacked"
    [1]=>
    int(1)
  }
}
evaluate 1
drop nested
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(6) "nested"
  [3]=>
  int(1)
  [4]=>
  array(2) {
    [0]=>
    string(6) "nested"
    [1]=>
    int(1)
  }
}
failed
int(2)
int(2)
TypeError
evaluate 2
int(2)
Call to private EntryHidden::__construct() from global scope
drop first
drop default
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "first"
  [3]=>
  int(5)
  [4]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    int(5)
  }
}
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(9) "EntryBase"
  [2]=>
  string(7) "default"
  [3]=>
  int(5)
  [4]=>
  array(1) {
    [0]=>
    string(7) "default"
  }
}
drop extra
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "extra"
  [3]=>
  int(5)
  [4]=>
  array(3) {
    [0]=>
    string(5) "extra"
    [1]=>
    int(5)
    [2]=>
    int(42)
  }
}
drop named
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "named"
  [3]=>
  int(5)
  [4]=>
  array(2) {
    [0]=>
    string(5) "named"
    [1]=>
    int(5)
  }
}
drop unpacked
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(8) "unpacked"
  [3]=>
  int(5)
  [4]=>
  array(2) {
    [0]=>
    string(8) "unpacked"
    [1]=>
    int(5)
  }
}
evaluate 5
drop nested
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(6) "nested"
  [3]=>
  int(5)
  [4]=>
  array(2) {
    [0]=>
    string(6) "nested"
    [1]=>
    int(5)
  }
}
failed
int(6)
int(6)
TypeError
evaluate 6
int(6)
Call to private EntryHidden::__construct() from global scope
drop first
drop default
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "first"
  [3]=>
  int(11)
  [4]=>
  array(2) {
    [0]=>
    string(5) "first"
    [1]=>
    int(11)
  }
}
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(9) "EntryBase"
  [2]=>
  string(7) "default"
  [3]=>
  int(5)
  [4]=>
  array(1) {
    [0]=>
    string(7) "default"
  }
}
drop extra
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "extra"
  [3]=>
  int(11)
  [4]=>
  array(3) {
    [0]=>
    string(5) "extra"
    [1]=>
    int(11)
    [2]=>
    int(42)
  }
}
drop named
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "named"
  [3]=>
  int(11)
  [4]=>
  array(2) {
    [0]=>
    string(5) "named"
    [1]=>
    int(11)
  }
}
drop unpacked
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(8) "unpacked"
  [3]=>
  int(11)
  [4]=>
  array(2) {
    [0]=>
    string(8) "unpacked"
    [1]=>
    int(11)
  }
}
evaluate 11
drop nested
array(5) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(6) "nested"
  [3]=>
  int(11)
  [4]=>
  array(2) {
    [0]=>
    string(6) "nested"
    [1]=>
    int(11)
  }
}
failed
int(12)
int(12)
TypeError
evaluate 12
int(12)
Call to private EntryHidden::__construct() from global scope
drop first
drop default
int(7)
array(6) {
  [0]=>
  string(4) "base"
  [1]=>
  string(10) "EntryChild"
  [2]=>
  string(5) "pause"
  [3]=>
  int(7)
  [4]=>
  array(2) {
    [0]=>
    string(5) "pause"
    [1]=>
    int(7)
  }
  [5]=>
  int(29)
}
drop pause
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn constructor_promotion() {
    super::assert_php(
        r#"<?php class R { public function __construct(private float $w, private float $h) {} public function a() { return $this->w * $this->h; } } $r = new R(3, 4); echo $r->a();"#,
        b"12",
        0,
    );
}

#[test]
fn constructor_receiver() {
    super::assert_php(
        super::shared::OOP_CONSTRUCTOR_RECEIVER,
        r#"object(ChildReceiver)#1 (0) refcount(3){
}
object(ChildReceiver)#1 (0) refcount(4){
}
object(ChildReceiver)#1 (0) refcount(2){
}
destroy
object(ChildReceiver)#1 (0) refcount(3){
}
object(ChildReceiver)#1 (0) refcount(4){
}
failed
object(ChildReceiver)#1 (0) refcount(3){
}
object(ChildReceiver)#1 (0) refcount(4){
}
object(ChildReceiver)#1 (0) refcount(2){
}
destroy
object(Receiver)#1 (0) refcount(3){
}
object(Receiver)#1 (0) refcount(4){
}
object(Receiver)#1 (0) refcount(3){
}
object(Receiver)#1 (0) refcount(4){
}
destroy
object(Receiver)#1 (0) refcount(3){
}
object(Receiver)#1 (0) refcount(4){
}
destroy
object(ChildReceiver)#4 (0) refcount(3){
}
object(ChildReceiver)#4 (0) refcount(4){
}
bool(true)
object(ChildReceiver)#4 (0) refcount(3){
}
destroy
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn ctor_abstract_class_concrete_ctor() {
    super::assert_php(
        r#"<?php
// PHP's do_inheritance_check_on_method tests the *prototype method's*
// ACC_ABSTRACT flag, not whether its declaring class is abstract.
// A concrete constructor in an abstract class has no prototype, so a
// grandchild may declare a completely different constructor signature.
interface F {}
abstract class A {
    public function __construct(?int $v = 1, bool $d = false, ?F $f = null) {}
}
class B extends A {
    public function __construct($stream, int $v = 1, ?bool $d = null, ?F $f = null) {}
}
class C extends B {
    public function __construct(int $v = 1, ?bool $d = null, ?F $f = null) {}
}
$c = new C(7);
echo "OK\n";
"#,
        b"OK\n",
        0,
    );
}

#[test]
fn ctor_exception() {
    super::assert_php(
        r#"<?php
class E { public function __construct() { throw new RuntimeException("boom"); } }
try { new E(); } catch (RuntimeException $e) { echo "caught: ", $e->getMessage(), "\n"; }
"#,
        b"caught: boom\n",
        0,
    );
}

#[test]
fn ctor_failure_object_handle() {
    super::assert_php(
        r#"<?php
// A constructor that throws releases the half-built object: the object store
// reuses its handle for the next allocation.
class A
{
    public function __construct()
    {
        throw new Exception("x");
    }
}
try {
    new A;
} catch (Exception $e) {
    echo "caught\n";
}
$a = new stdClass;
echo spl_object_id($a), "\n";
$b = new stdClass;
echo spl_object_id($b), "\n";
"#,
        b"caught\n1\n3\n",
        0,
    );
}

#[test]
fn declared_append_transitions() {
    super::assert_php(
        super::shared::OOP_DECLARED_APPEND_TRANSITIONS,
        r#"rhs 7
rhs 8
rhs 9
[0,true,1.5,"s",null,[4],7]
{"items":{"0":0,"2":1.5,"3":"s","4":null,"5":[4],"6":7,"7":"v7","9":"v9","10":10}}
{"0":0,"2":1.5,"3":"s","4":null,"5":[4],"6":7,"7":"v7","9":"v9","10":10,"11":11}
rhs 12
{"items":{"mixed":1,"0":"v12"}}
rhs 13
Error Cannot add element to the array as the next element is already occupied
{"items":{"9223372036854775807":1}}
rhs 14
rhs 15
{"items":["v14","v15"]}
rhs 14
hook
rhs 15
hook
hook
{"storage":[1,"v14","v15"],"items":[1,"v14","v15"]}
rhs 14
magic items
rhs 15
magic items
{"storage":[1,"v14","v15"]}
rhs 14
initialize
rhs 15
{"items":["initialized","v14","v15"]}
rhs 14
Error Cannot indirectly modify readonly property FrozenState::$items
rhs 15
Error Cannot indirectly modify readonly property FrozenState::$items
{"items":[1]}
rhs 14
Error Cannot indirectly modify private(set) property SetterState::$items from global scope
rhs 15
Error Cannot indirectly modify private(set) property SetterState::$items from global scope
{"items":[1]}
rhs 14
rhs 15
{"items":["v14","v15"]}
warning Undefined variable $missing
{"items":[20,21]}
pause
24
{"items":[22,23,24]}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declared_location_reentry() {
    super::assert_php(
        super::shared::OOP_DECLARED_LOCATION_REENTRY,
        r#"Implicit conversion from float 1.5 to int loses precision
array(1) {
  ["handler"]=>
  int(11)
}
Array to string conversion
string(10) "startArray"
array(1) {
  ["handler"]=>
  int(13)
}
NULL
array(1) {
  [0]=>
  int(7)
}
string(11) "replacement"
string(7) "cleanup"
array(1) {
  ["ghost"]=>
  array(1) {
    [0]=>
    int(1)
  }
}
array(2) {
  ["proxy"]=>
  int(2)
  ["bound"]=>
  int(3)
}
array(1) {
  ["raw"]=>
  array(1) {
    [0]=>
    int(4)
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declared_property_append_guards() {
    super::assert_php(
        super::shared::OOP_DECLARED_PROPERTY_APPEND_GUARDS,
        r#"array(3) {
  [0]=>
  int(1)
  [1]=>
  string(1) "x"
  [2]=>
  float(2.5)
}
array(4) {
  [0]=>
  int(1)
  [1]=>
  string(1) "x"
  [2]=>
  float(2.5)
  [3]=>
  int(3)
}
int(12)
int(11)
Error

Deprecated: Creation of dynamic property MagicAppend::$missing is deprecated in /case.php on line 20
array(1) {
  [0]=>
  int(7)
}
TypeError
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declared_property_cache() {
    super::assert_php(
        super::shared::OOP_DECLARED_PROPERTY_CACHE,
        r#"string(6) "public"
string(6) "public"
string(5) "other"
string(6) "public"
string(7) "private"
string(7) "private"
string(6) "public"
string(7) "updated"
string(7) "updated"
string(11) "magic value"
string(7) "private"
int(4)
int(4)
int(4)
int(4)
Typed property TypedSlot::$value must not be accessed before initialization
initialized
int(32)
int(32)
int(32)
int(1)
int(2)
string(5) "other"
int(7)
int(7)
bool(false)
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declared_property_write_cache() {
    super::assert_php(
        super::shared::OOP_DECLARED_PROPERTY_WRITE_CACHE,
        r#"int(1)
int(3)
int(5)
int(7)
int(9)
string(4) "keep"
int(34)
Cannot assign stdClass to property CounterSlot::$value of type int
int(29)
bool(true)
magic value 99
Cannot modify private(set) property ScopedWriteSlot::$value from global scope
int(11)
destroy 40
int(100)
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  int(2)
  [3]=>
  int(0)
}
array(6) {
  [0]=>
  int(4)
  [1]=>
  int(3)
  [2]=>
  int(9)
  [3]=>
  int(9)
  [4]=>
  int(13)
  [5]=>
  int(12)
}
int(12)
array(4) {
  [0]=>
  int(12)
  [1]=>
  int(14)
  [2]=>
  int(14)
  [3]=>
  int(12)
}
array(6) {
  [0]=>
  int(16)
  [1]=>
  int(15)
  [2]=>
  int(45)
  [3]=>
  int(13)
  [4]=>
  int(13)
  [5]=>
  int(12)
}
int(12)
array(4) {
  [0]=>
  int(0)
  [1]=>
  int(2)
  [2]=>
  int(2)
  [3]=>
  int(0)
}
array(6) {
  [0]=>
  int(4)
  [1]=>
  int(3)
  [2]=>
  int(9)
  [3]=>
  int(9)
  [4]=>
  int(13)
  [5]=>
  int(12)
}
int(12)
array(4) {
  [0]=>
  int(12)
  [1]=>
  int(14)
  [2]=>
  int(14)
  [3]=>
  int(12)
}
array(6) {
  [0]=>
  int(16)
  [1]=>
  int(15)
  [2]=>
  int(45)
  [3]=>
  int(13)
  [4]=>
  int(13)
  [5]=>
  int(12)
}
int(12)
array(4) {
  [0]=>
  int(12)
  [1]=>
  int(14)
  [2]=>
  int(14)
  [3]=>
  int(12)
}
array(6) {
  [0]=>
  int(16)
  [1]=>
  int(15)
  [2]=>
  int(45)
  [3]=>
  int(13)
  [4]=>
  int(13)
  [5]=>
  int(12)
}
int(12)
array(4) {
  [0]=>
  int(12)
  [1]=>
  int(14)
  [2]=>
  int(14)
  [3]=>
  int(12)
}
array(6) {
  [0]=>
  int(15)
  [1]=>
  int(14)
  [2]=>
  int(42)
  [3]=>
  int(10)
  [4]=>
  int(14)
  [5]=>
  int(15)
}
int(15)
Cannot increment a reference held by property CounterSlot::$value of type int past its maximal value
bool(true)
read hook
write hook
read hook
write hook
read hook
write hook
read hook
write hook
array(4) {
  [0]=>
  int(4)
  [1]=>
  int(6)
  [2]=>
  int(6)
  [3]=>
  int(4)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn declared_row_transfer() {
    super::assert_php(
        super::shared::OOP_DECLARED_ROW_TRANSFER,
        r#"[[{"id":0,"live":7},{"id":1,"live":7},{"id":2,"live":7},{"id":3,"live":7},{"id":4,"live":7}],{"id":0,"live":7},{"id":200,"live":7},{"id":39,"live":7},{"id":-1,"live":7}]
[[1],[2],[[1],[2]],[[1],[2],[[1],[2]]],[[1],[2],[[1],[2]],[[1],[2],[[1],[2]]]]]
drop last
saved
drop 0
drop 1
drop 2
drop 3
drop 4
drop 5
drop 6
drop 7
drop 8
drop 9
"#.as_bytes(),
        0,
    );
}

#[test]
fn deprecated_trait() {
    super::assert_php(
        r#"<?php
#[\Deprecated("do not use", since: "1.2")]
trait Old {}

class UsesOld {
    use Old;
}

// the trait's message suffix comes from the attribute
#[\Deprecated]
trait Plain {}

class UsesPlain {
    use Plain;
}

// a trait using a deprecated trait names the inner trait as the user
class UsesNested {
    use Outer;
}

trait Outer {
    use Plain;
}
"#,
        r#"
Deprecated: Trait Old used by UsesOld is deprecated since 1.2, do not use in /case.php on line 5

Deprecated: Trait Plain used by UsesPlain is deprecated in /case.php on line 13

Fatal error: Uncaught Error: Trait "Outer" not found in /case.php:18
Stack trace:
#0 {main}
  thrown in /case.php on line 18
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn destructors() {
    super::assert_php(
        r#"<?php
// Destructors: ctor failure skips the dtor; private/protected dtors are only
// called from an accessible scope and are skipped (with a warning) at shutdown
class Ok
{
    function __construct()
    {
        echo "Ok ctor\n";
    }
    function __destruct()
    {
        echo "Ok dtor\n";
    }
}
class Fails
{
    function __construct()
    {
        throw new Exception("boom");
    }
    function __destruct()
    {
        echo "Fails dtor (must not run)\n";
    }
}
class Prot
{
    protected function __destruct()
    {
        echo "Prot dtor\n";
    }
}
class Priv
{
    private function __destruct()
    {
        echo "Priv dtor\n";
    }
}
class Scoped
{
    protected function __destruct()
    {
        echo "Scoped dtor\n";
    }
    static function drop()
    {
        $x = new Scoped;
        $x = null;
    }
}

$o = new Ok;
$o = null;

try {
    new Fails;
} catch (Exception $e) {
    echo "caught: ", $e->getMessage(), "\n";
}

Scoped::drop();

$p = new Prot;
$q = new Priv;
echo "end\n";
"#,
        r#"Ok ctor
Ok dtor
caught: boom
Scoped dtor
end

Warning: Call to private Priv::__destruct() from global scope during shutdown ignored in Unknown on line 0

Warning: Call to protected Prot::__destruct() from global scope during shutdown ignored in Unknown on line 0
"#.as_bytes(),
        0,
    );
}

#[test]
fn direct_property_paths() {
    super::assert_php(
        super::shared::OOP_DIRECT_PROPERTY_PATHS,
        r#"array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  int(17)
}
array(2) {
  [0]=>
  int(6)
  [1]=>
  int(17)
}
array(2) {
  [0]=>
  int(16)
  [1]=>
  int(17)
}
int(33)
array(4) {
  [1]=>
  &int(33)
  [0]=>
  int(22)
  [-1]=>
  int(44)
  ["key"]=>
  int(55)
}
array(1) {
  [0]=>
  int(12)
}
array(1) {
  [0]=>
  int(24)
}
array(1) {
  [0]=>
  int(0)
}
Cannot indirectly modify private(set) property GuardedItems::$items from global scope
array(1) {
  [0]=>
  int(0)
}
array(1) {
  [0]=>
  int(0)
}
Cannot indirectly modify readonly property FrozenItems::$items
array(1) {
  [0]=>
  int(0)
}
get
array(1) {
  [0]=>
  int(4)
}
get
Indirect modification of HookItems::$items is not allowed
get
array(1) {
  [0]=>
  int(4)
}
read items
array(1) {
  [0]=>
  int(8)
}
read items
Indirect modification of overloaded property MagicItems::$items has no effect
read items
array(1) {
  [0]=>
  int(8)
}
Typed property UninitializedItems::$items must not be accessed before initialization
array(1) {
  [0]=>
  int(7)
}
free item
array(1) {
  [0]=>
  int(60)
}
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
int(22)
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(3)
}
array(1) {
  [0]=>
  int(3)
}
array(1) {
  [0]=>
  int(7)
}
array(1) {
  [0]=>
  int(1)
}
free item
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(3)
}
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(5)
}
array(1) {
  [0]=>
  string(6) "shared"
}
Cannot indirectly modify private(set) property GuardedItems::$items from global scope
array(1) {
  [0]=>
  int(0)
}
Cannot indirectly modify readonly property FrozenItems::$items
array(1) {
  [0]=>
  int(0)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dynamic_location_reentry() {
    super::assert_php(
        super::shared::OOP_DYNAMIC_LOCATION_REENTRY,
        r#"int(0)
string(6) "OLDrhs"
string(7) "missing"
int(3)
string(3) "NEW"
string(6) "OLDrhs"
int(8)
string(3) "NEW"
int(0)
int(20)
string(3) "NEW"
int(0)
bool(false)
string(3) "NEW"
string(6) "OLDrhs"
int(0)
array(4) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  ["nested"]=>
  array(2) {
    [0]=>
    int(3)
    [1]=>
    int(4)
  }
  [2]=>
  int(5)
}
string(9) "converted"
string(9) "converted"
int(2)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dynamic_property_reads() {
    super::assert_php(
        super::shared::OOP_DYNAMIC_PROPERTY_READS,
        r#"int(11)
int(11)
int(33)
int(33)
int(22)
int(22)
int(77)
int(77)
isset value
string(7) "missing"
get value
int(66)
string(7) "missing"
Cannot access private property HiddenRow::$value
hook
int(55)
hook
int(55)
int(11)
int(11)
int(88)
int(88)
get value
isset value
int(66)
string(7) "missing"
Undefined property: DynamicRow::$value
NULL
string(7) "missing"
int(10)
int(10)
NULL
string(7) "missing"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
Undefined property: stdClass::$value
NULL
string(7) "missing"
int(10)
int(10)
NULL
string(7) "missing"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
string(7) "numeric"
string(5) "xxxxx"
string(6) "xxxxxy"
string(6) "xxxxxz"
string(6) "xxxxxz"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
released
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(5)
}
string(5) "xxxxx"
int(7)
released
string(17) "through reference"
string(5) "xxxxx"
string(6) "xxxxxy"
string(6) "xxxxxz"
string(6) "xxxxxz"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
released
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(5)
}
string(5) "xxxxx"
int(7)
released
string(17) "through reference"
string(5) "xxxxx"
string(6) "xxxxxy"
string(6) "xxxxxz"
string(6) "xxxxxz"
array(2) {
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
released
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(5)
}
string(5) "xxxxx"
int(7)
released
string(17) "through reference"
RowChild
released
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dynamic_scalar_overwrite() {
    super::assert_php(
        super::shared::OOP_DYNAMIC_SCALAR_OVERWRITE,
        r#"value=2
other=4
int(6)
int(8)
int(6)
create value
create other
value=2
other=4
int(6)
create value
int(8)
int(6)
value=2
other=4
int(6)
int(8)
int(6)
Cannot access private property HiddenBox::$value
value=2
other=4
int(6)
int(8)
int(6)
array(2) {
  ["value"]=>
  int(3)
  [1]=>
  int(4)
}
drop 10
int(14)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn early_binding_type_resolution() {
    super::assert_php(
        r#"<?php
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
"#,
        b"B\nobject(Z)#2 (0) {\n}\nobject(Z)#2 (0) {\n}\n",
        0,
    );
}

#[test]
fn empty_property_return() {
    super::assert_php(
        super::shared::OOP_EMPTY_PROPERTY_RETURN,
        r#"finally
int(0)
int(17)
int(37)
int(41)
finally
int(0)
int(17)
int(37)
int(41)
finally
int(1)
int(19)
int(31)
int(43)
finally
int(1)
int(17)
int(37)
int(41)
count called
count called
count called
count called
finally
int(1)
int(17)
int(37)
int(41)
finally
int(1)
int(17)
int(37)
int(41)
count(): Argument #1 ($value) must be of type Countable|array, false given
WorkQueue::consume 0
consume finished
array(0) {
}
WorkQueue::consume 0
consume finished
negative
array(0) {
}
WorkQueue::consume 0
consume finished
array(0) {
}
int(1)
int(2)
int(2)
get called
bool(true)
get called
bool(true)
get called
bool(true)
local count
bool(false)
local count
bool(false)
local count
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn exceptions() {
    super::assert_php(
        r#"<?php
try {
    throw new Exception("boom");
    echo "not reached\n";
} catch (Exception $e) {
    echo "caught: ", $e->getMessage(), "\n";
}
try {
    throw new RuntimeException("rt");
} catch (RuntimeException $e) {
    echo "rt caught: ", $e->getMessage(), "\n";
}
try {
    try {
        throw new Exception("inner");
    } finally {
        echo "finally1\n";
    }
} catch (Exception $e) {
    echo "outer caught: ", $e->getMessage(), "\n";
}
function f() { throw new Exception("from fn"); }
try { f(); } catch (Exception $e) { echo "fn caught: ", $e->getMessage(), "\n"; }
echo "done\n";
"#,
        b"caught: boom\nrt caught: rt\nfinally1\nouter caught: inner\nfn caught: from fn\ndone\n",
        0,
    );
}

#[test]
fn final_promoted_param() {
    super::assert_php(
        r#"<?php
// `final` alone promotes a constructor parameter (promotion_flags includes
// ACC_FINAL), and the property reports IS_FINAL
class C {
    public function __construct(final $a, public $b, final public int $c = 1) {}
}
$rc = new ReflectionClass('C');
foreach ($rc->getProperties() as $p) {
    printf("%s final=%d mod=%d\n", $p->getName(), $p->isFinal(), $p->getModifiers());
}
$c = new C(1, 2);
$c->a = 5;
try {
    $c->a = 6;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        b"a final=1 mod=33\nb final=0 mod=1\nc final=1 mod=33\n",
        0,
    );
}

#[test]
fn finally() {
    super::assert_php(
        r#"<?php try { try { throw new Exception("i"); } finally { echo "fin
"; } } catch (Exception $e) { echo "c: ", $e->getMessage(), "
"; }"#,
        b"fin\nc: i\n",
        0,
    );
}

#[test]
fn hot_clone_property_references() {
    super::assert_php(
        super::shared::OOP_HOT_CLONE_PROPERTY_REFERENCES,
        r#"string(5) "value"
int(11)
int(32)
int(73)
int(73)
int(73)
string(5) "typed"
int(11)
int(32)
int(73)
int(73)
int(73)
string(7) "dynamic"
int(11)
int(32)
int(73)
int(73)
int(73)
typed alias retained
int(73)
string(8) "released"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iface_const_visibility_narrowed() {
    super::assert_php(
        r#"<?php
// do_inherit_constant_check: an own constant may not narrow the interface's
interface I {
    public const FOO = 'foo';
}

class C implements I {
    private const FOO = 'foo';
}
"#,
        r#"
Fatal error: Access level to C::FOO must be public (as in interface I) in /case.php on line 7
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn inheritance() {
    super::assert_php(super::shared::OOP_INHERITANCE, b"7\n3,4\n6\n", 0);
}

#[test]
fn instance_defaults() {
    super::assert_php(
        super::shared::OOP_INSTANCE_DEFAULTS,
        r#"array(0) {
}
array(0) {
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(0)
}
array(1) {
  [0]=>
  int(3)
}
bool(false)
int(0)
int(1)
array(1) {
  [0]=>
  int(0)
}
array(0) {
}
array(0) {
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(1)
}
array(1) {
  [0]=>
  int(3)
}
bool(false)
int(1)
int(2)
array(1) {
  [0]=>
  int(1)
}
array(0) {
}
array(0) {
}
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(2)
}
array(1) {
  [0]=>
  int(3)
}
bool(false)
int(2)
int(3)
array(1) {
  [0]=>
  int(2)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn instance_method_cache() {
    super::assert_php(
        super::shared::OOP_INSTANCE_METHOD_CACHE,
        r#"string(15) "MethodInherited"
string(15) "MethodInherited"
string(8) "override"
string(15) "MethodInherited"
string(8) "override"
string(8) "override"
array(2) {
  [0]=>
  string(5) "VaLuE"
  [1]=>
  array(0) {
  }
}
string(15) "MethodInherited"
Call to a member function VaLuE() on null
string(15) "MethodInherited"
string(8) "override"
string(12) "child public"
array(2) {
  [0]=>
  string(12) "base private"
  [1]=>
  string(14) "base protected"
}
string(12) "child public"
array(2) {
  [0]=>
  string(6) "hidden"
  [1]=>
  array(1) {
    [0]=>
    string(8) "argument"
  }
}
string(15) "MethodInherited"
array(2) {
  [0]=>
  string(12) "base private"
  [1]=>
  string(14) "base protected"
}
string(12) "child public"
array(2) {
  [0]=>
  string(6) "hidden"
  [1]=>
  array(1) {
    [0]=>
    string(8) "argument"
  }
}
string(15) "MethodInherited"
string(12) "child public"
string(12) "base private"
string(12) "child public"
string(15) "MethodInherited"
string(15) "MethodInherited"
string(8) "override"
array(2) {
  [0]=>
  string(5) "value"
  [1]=>
  array(0) {
  }
}
string(8) "override"
Call to private method MethodBase::scoped() from global scope
Call to protected method MethodBase::hidden() from global scope
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn instanceof_scope_and_literal() {
    super::assert_php(
        r#"<?php
// PHP's `new stdClass instanceof self` throw happens at run time; a constant
// instanceof operand is a compile-time false instead of an error.
var_dump("abc" instanceof stdClass);
try {
    new stdClass instanceof self;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
$fn = function () {
    try {
        new stdClass instanceof parent;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
};
$fn();
class A {}
$o = new A();
var_dump($o instanceof A, $o instanceof ('A'));
"#,
        r#"bool(false)
Cannot access "self" when no class scope is active
Cannot access "parent" when no class scope is active
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn interfaces_static() {
    super::assert_php(
        r#"<?php
interface Greetable {
    public function greet(): string;
}
abstract class Animal implements Greetable {
    public string $name;
    public function __construct(string $name) { $this->name = $name; }
    abstract public function sound(): string;
    public function greet(): string { return $this->name . " says " . $this->sound(); }
}
class Dog extends Animal {
    public function sound(): string { return "woof"; }
}
class Cat extends Animal {
    public function sound(): string { return "meow"; }
}
echo (new Dog("Rex"))->greet(), "\n";
echo (new Cat("Tom"))->greet(), "\n";

class Counter {
    public static int $count = 0;
    const LIMIT = 3;
    public static function inc(): int { return ++self::$count; }
}
echo Counter::inc(), Counter::inc(), "\n";
echo Counter::LIMIT, "\n";
$d = new Dog("A");
var_dump($d instanceof Dog, $d instanceof Cat, $d instanceof Animal, $d instanceof Greetable);
"#,
        b"Rex says woof\nTom says meow\n12\n3\nbool(true)\nbool(false)\nbool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn introspection() {
    super::assert_php(
        r#"<?php
class A { public int $x = 1; }
class B extends A { public string $s = "bee"; public function f() { return "B::f"; } }
$b = new B();
echo B::class, "\n", get_class($b), "\n", get_parent_class($b), "\n";
echo method_exists($b, "f") ? "y" : "n", property_exists($b, "s") ? "y" : "n", "\n";
var_dump($b);
"#,
        b"B\nB\nA\nyy\nobject(B)#1 (2) {\n  [\"x\"]=>\n  int(1)\n  [\"s\"]=>\n  string(3) \"bee\"\n}\n",
        0,
    );
}

#[test]
fn iterator_both_interfaces() {
    super::assert_php(
        r#"<?php
// implement_iterator / implement_aggregate
class A implements Iterator, IteratorAggregate {}
"#,
        r#"
Fatal error: Class A cannot implement both Iterator and IteratorAggregate at the same time in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn iterator_interface_both_allowed() {
    super::assert_php(
        r#"<?php
// an interface may extend both: the conflict check only runs for classes
interface I extends Iterator, IteratorAggregate {}
echo "ok\n";
"#,
        b"ok\n",
        0,
    );
}

#[test]
fn late_scope_lookup() {
    super::assert_php(
        r#"<?php
// self/parent/static in a file/eval body or a closure is a run-time lookup
// (is_scope_known is false there), so the error is catchable.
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
"#,
        r#"string(52) "Cannot access "static" when no class scope is active"
string(52) "Cannot access "parent" when no class scope is active"
string(50) "Cannot access "self" when no class scope is active"
string(52) "Cannot access "static" when no class scope is active"
Cannot access "self" when no class scope is active
int(1)
string(1) "C"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn lazy_ghost_retry_storage() {
    super::assert_php(
        super::shared::OOP_LAZY_GHOST_RETRY_STORAGE,
        b"int(42)\nint(42)\nint(42)\nint(42)\nint(42)\nretry\nint(123)\nint(123)\nint(123)\nint(123)\nint(123)\nint(123)\n",
        0,
    );
}

#[test]
fn lexical_class_constant_cache() {
    super::assert_php(
        super::shared::OOP_LEXICAL_CLASS_CONSTANT_CACHE,
        r#"Constant ConstantParent::OLD_LABEL is deprecated, use LABEL instead
Constant ConstantParent::OLD_LABEL is deprecated, use LABEL instead
Constant ConstantParent::OLD_LABEL is deprecated, use LABEL instead
Constant ConstantParent::OLD_LABEL is deprecated, use LABEL instead
array(6) {
  [0]=>
  string(7) "private"
  [1]=>
  string(9) "protected"
  [2]=>
  string(6) "parent"
  [3]=>
  string(6) "parent"
  [4]=>
  string(9) "evaluated"
  [5]=>
  string(3) "old"
}
array(6) {
  [0]=>
  string(7) "private"
  [1]=>
  string(9) "protected"
  [2]=>
  string(6) "parent"
  [3]=>
  string(5) "child"
  [4]=>
  string(9) "evaluated"
  [5]=>
  string(3) "old"
}
array(6) {
  [0]=>
  string(7) "private"
  [1]=>
  string(9) "protected"
  [2]=>
  string(6) "parent"
  [3]=>
  string(5) "child"
  [4]=>
  string(9) "evaluated"
  [5]=>
  string(3) "old"
}
array(6) {
  [0]=>
  string(7) "private"
  [1]=>
  string(9) "protected"
  [2]=>
  string(6) "parent"
  [3]=>
  string(6) "parent"
  [4]=>
  string(9) "evaluated"
  [5]=>
  string(3) "old"
}
string(6) "parent"
string(6) "parent"
string(6) "parent"
string(5) "child"
string(5) "child"
string(6) "parent"
Class "ConstantAlias" not found
autoload ConstantAlias
string(5) "child"
string(5) "child"
string(7) "private"
string(7) "private"
Cannot access private constant ConstantParent::PRIVATE_LABEL
string(7) "private"
bool(true)
bool(true)
string(5) "ready"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn linked_member_order() {
    super::assert_php(
        super::shared::OOP_LINKED_MEMBER_ORDER,
        r#"array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  string(6) "second"
}
array(0) {
}
array(0) {
}
array(6) {
  [0]=>
  string(9) "ownMethod"
  [1]=>
  string(10) "overridden"
  [2]=>
  string(6) "__CaLL"
  [3]=>
  string(5) "alias"
  [4]=>
  string(9) "fromTrait"
  [5]=>
  string(8) "retained"
}
array(3) {
  [0]=>
  string(3) "own"
  [1]=>
  string(10) "traitField"
  [2]=>
  string(9) "inherited"
}
array(3) {
  [0]=>
  string(5) "CHILD"
  [1]=>
  string(11) "TRAIT_VALUE"
  [2]=>
  string(4) "BASE"
}
array(6) {
  [0]=>
  string(9) "ownMethod"
  [1]=>
  string(10) "overridden"
  [2]=>
  string(6) "__CaLL"
  [3]=>
  string(5) "alias"
  [4]=>
  string(9) "fromTrait"
  [5]=>
  string(8) "retained"
}
array(3) {
  [0]=>
  string(3) "own"
  [1]=>
  string(10) "traitField"
  [2]=>
  string(9) "inherited"
}
array(3) {
  [0]=>
  string(5) "CHILD"
  [1]=>
  string(11) "TRAIT_VALUE"
  [2]=>
  string(4) "BASE"
}
missing2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn list_assign_mixed_keys_line() {
    super::assert_php(
        r#"<?php
// the mixed keyed/unkeyed error reports the line of the previous element
$array = [];

list(
    '' => $foo,
    $bar
) = $array;
"#,
        r#"
Fatal error: Cannot mix keyed and unkeyed array entries in assignments in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn list_ref_nullsafe() {
    super::assert_php(
        r#"<?php
// compile_assign: a by-ref list target makes the source a write fetch.
[&$y] = $y->y?->y;
"#,
        r#"
Fatal error: Cannot take reference of a nullsafe chain in /case.php on line 3
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn magic_get_write_through() {
    super::assert_php(
        r#"<?php
// A `&__get` reference is the write target for a dimension write, and only
// __isset (no __get) makes empty() report an empty value.

class Bag {
    private $s = ['list' => [1]];
    public function &__get($n) { return $this->s[$n]; }
    public function __set($n, $v) { $this->s[$n] = $v; }
}
$b = new Bag;
$b->list[1] = 2;
$b->list[] = 3;
var_dump($b->list);

class Guard {
    private $data = [];
    public function __construct($d) { $this->data = $d; }
    public function __isset($n) { return isset($this->data[$n]); }
}
$g = new Guard(['k' => '']);
var_dump(isset($g->k), empty($g->k));
$g2 = new Guard(['k' => 'v']);
var_dump(isset($g2->k), empty($g2->k));
$g3 = new Guard([]);
var_dump(isset($g3->k), empty($g3->k));
"#,
        r#"array(3) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  int(3)
}
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn magic_method_declaration_errors() {
    super::assert_php(
        r#"<?php
// `check_magic_method_implementation` runs after the body compiles, at
// the declaration line, in PHP's own check order.
$cases = [
    'class A { static protected function __toString($a, $b) {} }',
    'class A { static function __serialize($a) {} }',
    'class A { function __set(\Countable $n, $v) {} }',
    'class A { function __call(string $n, \Arguments $a) {} }',
    'class A { static function __callStatic(string $n, \Arguments $a) {} }',
    'class A { public function __unserialize(string $n) {} }',
    'class A { public static function __set_state(int $p) {} }',
    'class A { static function __destruct($x) {} }',
    'trait T { public function __toString(): int {} }',
    'class A { function __debugInfo(): int {} }',
    'class A { function __construct(): never {} }',
    'class A { function __set(&$n, $v) {} }',
    'abstract class P { abstract public function __construct(); }
     class A extends P { public function __construct() {} }
     class B extends A { protected function __construct() {} }',
];
foreach ($cases as $i => $code) {
    echo "-- $i\n";
    try {
        eval($code);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
// only the first fatal error is reported; the visibility warning still shows
class W { protected function __get(int $n) {} }
echo "done\n";
"#,
        r#"
Warning: The magic method W::__get() must have public visibility in /case.php on line 30

Fatal error: W::__get(): Parameter #1 ($n) must be of type string when declared in /case.php on line 30
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn magic_method_visibility() {
    super::assert_php(
        r#"<?php
// A non-public magic method still compiles, with a warning naming the class
// and method (API.c:2801). Only the methods PHP checks warn.
class Priv {
    private function __unset($a) {}
    protected function __invoke() {}
}
class Sub extends Priv {
    protected function __sleep() {}
}
// __destruct and __construct are not part of the public-visibility check
class Dtor {
    private function __destruct() {}
}
echo "done\n";
"#,
        r#"
Warning: The magic method Priv::__unset() must have public visibility in /case.php on line 5

Warning: The magic method Priv::__invoke() must have public visibility in /case.php on line 6

Warning: The magic method Sub::__sleep() must have public visibility in /case.php on line 9
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn magic_methods() {
    super::assert_php(
        r#"<?php
class Money {
    public function __construct(private int $cents) {}
    public function __toString(): string { return "$" . number_format($this->cents / 100, 2); }
    public function __invoke(int $x): int { return $this->cents * $x; }
}
$m = new Money(1050);
echo $m, "|", $m(2), "\n";
class Proxy {
    public array $data = [];
    public function __get(string $n) { return $this->data[$n] ?? "[$n]"; }
    public function __set(string $n, $v): void { $this->data[$n] = $v; }
    public function __isset(string $n): bool { return isset($this->data[$n]); }
    public function __unset(string $n): void { unset($this->data[$n]); }
}
$p = new Proxy();
$p->name = "Ann";
echo $p->name, "|", $p->missing, "\n";
$c = clone $m;
echo $c, "\n";

// __call / __callStatic + undefined-call Errors
try { nosuchfn(1); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
class NoM { }
try { (new NoM())->m(1); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { NoM::sm(); } catch (Error $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
class WithCall { function __call($n, $a) { return "call:$n:" . implode(",", $a); } }
echo (new WithCall())->whatever(1, 2), "\n";
class WithStatic { static function __callStatic($n, $a) { return "static:$n"; } }
echo WithStatic::go(), "\n";
"#,
        r#"$10.50|2100
Ann|[missing]
$10.50
Error: Call to undefined function nosuchfn()
Error: Call to undefined method NoM::m()
Error: Call to undefined method NoM::sm()
call:whatever:1,2
static:go
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn magic_property_incdec() {
    super::assert_php(
        r#"<?php
// ++/-- and assign-op on an overloaded property read via __get (BP_VAR_R,
// no "Indirect modification" notice) and write back via __set
class Test
{
    private $real = 2;
    function __set($p, $v)
    {
        echo "__set($p)\n";
        $this->real = $v;
    }
    function __get($p)
    {
        echo "__get($p)\n";
        return $this->real;
    }
}
$o = new Test;
var_dump($o->a++);
var_dump($o->a);
var_dump(++$o->a);
var_dump($o->a);
var_dump($o->a += 10);
var_dump($o->a);
var_dump($o->a--);
var_dump($o->a);

// a real property still goes through storage, not __get
class Plain
{
    public $x = 1;
}
$p = new Plain;
$p->x++;
var_dump($p->x);
$p->x += 5;
var_dump($p->x);

// writing into a magic property's array value still warns
class Arr
{
    function __get($p)
    {
        return [1];
    }
    function __set($p, $v)
    {
    }
}
$a = new Arr;
$a->list[0] = 5;
"#,
        r#"__get(a)
__set(a)
int(2)
__get(a)
int(3)
__get(a)
__set(a)
int(4)
__get(a)
int(4)
__get(a)
__set(a)
int(14)
__get(a)
int(14)
__get(a)
__set(a)
int(14)
__get(a)
int(13)
int(2)
int(7)

Notice: Indirect modification of overloaded property Arr::$list has no effect in /case.php on line 51
"#.as_bytes(),
        0,
    );
}

#[test]
fn method_argument_dispatch() {
    super::assert_php(
        super::shared::OOP_METHOD_ARGUMENT_DISPATCH,
        r#"array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(11)
  [4]=>
  string(7) "default"
}
array(3) {
  [0]=>
  string(4) "base"
  [1]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(1)
    [4]=>
    string(7) "default"
  }
  [2]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(1)
    [4]=>
    string(7) "default"
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(1)
  [4]=>
  string(7) "default"
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(11)
  [4]=>
  int(1)
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(11)
  [4]=>
  int(1)
}
array(3) {
  [0]=>
  int(8)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(36)
}
array(3) {
  [0]=>
  int(9)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(45)
}
value 1
value 11
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(1)
  [4]=>
  int(11)
}
array(2) {
  [0]=>
  string(7) "missing"
  [1]=>
  array(2) {
    [0]=>
    int(1)
    ["named"]=>
    int(11)
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(1)
  [4]=>
  string(7) "default"
}
drop 1
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(11)
  [2]=>
  int(1)
}
value 11
drop 1
array(3) {
  [0]=>
  int(1)
  [1]=>
  int(11)
  [2]=>
  int(1)
}
value -1
drop 1
stop
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(13)
  [4]=>
  string(7) "default"
}
array(3) {
  [0]=>
  string(4) "base"
  [1]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(3)
    [4]=>
    string(7) "default"
  }
  [2]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(3)
    [4]=>
    string(7) "default"
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(3)
  [4]=>
  string(7) "default"
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(13)
  [4]=>
  int(3)
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(13)
  [4]=>
  int(3)
}
array(3) {
  [0]=>
  int(8)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(38)
}
array(3) {
  [0]=>
  int(9)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(47)
}
value 3
value 13
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(3)
  [4]=>
  int(13)
}
array(2) {
  [0]=>
  string(7) "missing"
  [1]=>
  array(2) {
    [0]=>
    int(3)
    ["named"]=>
    int(13)
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(3)
  [4]=>
  string(7) "default"
}
drop 3
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(13)
  [2]=>
  int(3)
}
value 13
drop 3
array(3) {
  [0]=>
  int(3)
  [1]=>
  int(13)
  [2]=>
  int(3)
}
value -1
drop 3
stop
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(15)
  [4]=>
  string(7) "default"
}
array(3) {
  [0]=>
  string(4) "base"
  [1]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(5)
    [4]=>
    string(7) "default"
  }
  [2]=>
  array(5) {
    [0]=>
    string(12) "DispatchBase"
    [1]=>
    string(12) "DispatchLeaf"
    [2]=>
    string(12) "DispatchLeaf"
    [3]=>
    int(5)
    [4]=>
    string(7) "default"
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(5)
  [4]=>
  string(7) "default"
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(15)
  [4]=>
  int(5)
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(15)
  [4]=>
  int(5)
}
array(3) {
  [0]=>
  int(8)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(40)
}
array(3) {
  [0]=>
  int(9)
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  int(49)
}
value 5
value 15
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(13) "DispatchChild"
  [2]=>
  string(13) "DispatchChild"
  [3]=>
  int(5)
  [4]=>
  int(15)
}
array(2) {
  [0]=>
  string(7) "missing"
  [1]=>
  array(2) {
    [0]=>
    int(5)
    ["named"]=>
    int(15)
  }
}
array(5) {
  [0]=>
  string(12) "DispatchBase"
  [1]=>
  string(12) "DispatchLeaf"
  [2]=>
  string(12) "DispatchLeaf"
  [3]=>
  int(5)
  [4]=>
  string(7) "default"
}
drop 5
array(3) {
  [0]=>
  int(5)
  [1]=>
  int(15)
  [2]=>
  int(5)
}
value 15
drop 5
array(3) {
  [0]=>
  int(5)
  [1]=>
  int(15)
  [2]=>
  int(5)
}
value -1
drop 5
stop
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_cache_eviction() {
    super::assert_php(
        super::shared::OOP_METHOD_CACHE_EVICTION,
        r#"int(6)
int(7)
int(8)
int(9)
int(10)
int(11)
int(12)
int(48)
int(7)
int(7)
int(7)
int(7)
int(7)
Call to private method Secret::read() from global scope
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_name_not_string() {
    super::assert_php(
        r#"<?php
// compile_method_call: a constant method name that is not a string is
// a compile error (unlike a property name, which is converted)
class Cls {
    function __call($name, $arg) {}
}

$cls = new Cls();
$cls->{0}();
"#,
        b"\nFatal error: Method name must be a string in /case.php on line 9\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn method_receiver_gc() {
    super::assert_php(
        super::shared::OOP_METHOD_RECEIVER_GC,
        b"1 1\n1 1\n1 1\n1 1\n1 1\n",
        0,
    );
}

#[test]
fn method_result_lifetime() {
    super::assert_php(
        super::shared::OOP_METHOD_RESULT_LIFETIME,
        r#"held 0
drop 0
int(3)
bool(true)
bool(true)
bool(true)
int(1)
held 1
drop 1
int(3)
bool(true)
bool(true)
bool(true)
int(2)
held 2
drop 2
int(3)
bool(true)
bool(true)
bool(false)
int(-1)
held 3
drop 3
int(3)
bool(true)
bool(true)
bool(false)
int(-1)
string(4) "text"
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(3)
}
bool(false)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn modifier_errors() {
    super::assert_php(
        r#"<?php
// add_member_modifier / add_class_modifier throw CompileError from
// the grammar action, so the message is produced at parse time, is catchable
// in eval/include, and reports the line of the token *after* the modifier
// list (the member keyword or the name), not the modifier itself.
$cases = [
    'class A1 { final abstract function f() {} }',
    'class A2 { public public $x; }',
    'class A3 { public protected $x; }',
    'final abstract class A4 {}',
    'final final class A5 {}',
    'readonly readonly class A6 {}',
    'abstract abstract class A7 {}',
    'class A8 { readonly function f() {} }',
    'class A9 { static const X = 1; }',
    'class A10 { abstract const X = 1; }',
    'class A11 { public(set) public(set) int $x; }',
    'class A12 { function __construct(public static $x) {} }',
    'class A13 {
        public
        static
        $x;
    }',
    'class A14 {
        final
        abstract
        function f() {}
    }',
    'new abstract class {};',
    'new final class {};',
    'new readonly readonly class {};',
    'new abstract final class {};',
];
foreach ($cases as $code) {
    try {
        eval($code);
        echo "no error\n";
    } catch (CompileError $e) {
        printf("%s (line %d)\n", $e->getMessage(), $e->getLine());
    }
}
"#,
        r#"Cannot use the final modifier on an abstract method (line 1)
Multiple access type modifiers are not allowed (line 1)
Multiple access type modifiers are not allowed (line 1)
Cannot use the final modifier on an abstract class (line 1)
Multiple final modifiers are not allowed (line 1)
Multiple readonly modifiers are not allowed (line 1)
Multiple abstract modifiers are not allowed (line 1)
Cannot use the readonly modifier on a method (line 1)
Cannot use the static modifier on a class constant (line 1)
Cannot use the abstract modifier on a class constant (line 1)
Multiple access type modifiers are not allowed (line 1)
Cannot use the static modifier on a parameter (line 1)
no error
Cannot use the final modifier on an abstract method (line 4)
Cannot use the abstract modifier on an anonymous class (line 1)
Cannot use the final modifier on an anonymous class (line 1)
Multiple readonly modifiers are not allowed (line 1)
Cannot use the abstract modifier on an anonymous class (line 1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn new_static_prop_chain() {
    super::assert_php(
        r#"<?php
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
"#,
        b"string(8) \"stdClass\"\nstring(11) \"ArrayObject\"\nint(2)\nstring(8) \"SplStack\"\n",
        0,
    );
}

#[test]
fn nul_property_name() {
    super::assert_php(
        r#"<?php
$cases = [
    'read'      => function ($o) { return $o->{"\0x"}; },
    'read_is'   => function ($o) { return $o->{"\0x"} ?? 'dflt'; },
    'write'     => function ($o) { $o->{"\0x"} = 1; return 'w'; },
    'isset'     => function ($o) { return isset($o->{"\0x"}); },
    'empty'     => function ($o) { return empty($o->{"\0x"}); },
    'unset'     => function ($o) { unset($o->{"\0x"}); return 'u'; },
    'dim_write' => function ($o) { $o->{"\0x"}[] = 1; return 'dw'; },
    'ref'       => function ($o) { $r = &$o->{"\0x"}; return 'r'; },
    'incr'      => function ($o) { $o->{"\0x"}++; return 'i'; },
    'compound'  => function ($o) { $o->{"\0x"} .= 'a'; return 'c'; },
    'empty_name'=> function ($o) { $o->{""} = 1; return 'e'; },
    'nul_only'  => function ($o) { $o->{"\0"} = 1; return 'n'; },
];
class M {
    function __get($n) { return "get:" . strlen($n); }
    function __set($n, $v) { echo "set:", strlen($n), "\n"; }
    function __isset($n) { echo "isset:", strlen($n), "\n"; return true; }
    function __unset($n) { echo "unset:", strlen($n), "\n"; }
}
foreach ([new stdClass, new M] as $o) {
    echo "== ", get_class($o), "\n";
    foreach ($cases as $name => $f) {
        try {
            $r = $f($o);
            echo "$name: "; var_dump($r);
        } catch (Error $e) {
            echo "$name: ", get_class($e), ": ", $e->getMessage(), "\n";
        }
    }
}
"#,
        r#"== stdClass
read: Error: Cannot access property starting with "\0"
read_is: string(4) "dflt"
write: Error: Cannot access property starting with "\0"
isset: bool(false)
empty: bool(true)
unset: Error: Cannot access property starting with "\0"
dim_write: Error: Cannot access property starting with "\0"
ref: Error: Cannot access property starting with "\0"
incr: Error: Cannot access property starting with "\0"
compound: Error: Cannot access property starting with "\0"
empty_name: string(1) "e"
nul_only: Error: Cannot access property starting with "\0"
== M
read: string(5) "get:2"
isset:2
read_is: string(5) "get:2"
set:2
write: string(1) "w"
isset:2
isset: bool(true)
isset:2
empty: bool(false)
unset:2
unset: string(1) "u"

Notice: Indirect modification of overloaded property M::$ has no effect in /case.php on line 9
dim_write: Error: [] operator not supported for strings

Notice: Indirect modification of overloaded property M::$ has no effect in /case.php on line 10
ref: string(1) "r"

Deprecated: Increment on non-numeric string is deprecated, use str_increment() instead in /case.php on line 11
set:2
incr: string(1) "i"
set:2
compound: string(1) "c"
set:0
empty_name: string(1) "e"
set:1
nul_only: string(1) "n"
"#.as_bytes(),
        0,
    );
}

#[test]
fn nullsafe() {
    super::assert_php(
        r#"<?php
class P { public function f() { return "F"; } }
$p = new P();
echo $p?->f(), "\n";
$n = null;
echo $n?->f() ?? "null", "\n";
echo $n?->x?->y ?? "deep", "\n";
echo $p?->missing ?? "miss", "\n";
"#,
        b"F\nnull\ndeep\nmiss\n",
        0,
    );
}

#[test]
fn nullsafe_return_by_ref() {
    super::assert_php(
        r#"<?php
// assert_not_short_circuited in compile_return.
function &get_bar_ref($foo) {
    return $foo?->bar;
}
"#,
        r#"
Fatal error: Cannot take reference of a nullsafe chain in /case.php on line 4
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn private_shadowing() {
    super::assert_php(
        r#"<?php
// A derived class may redeclare an ancestor's private method: calls from the
// ancestor's scope still bind the ancestor's private one
class Bar
{
    public function pub()
    {
        $this->priv();
    }
    private function priv()
    {
        echo "Bar::priv\n";
    }
}
class Foo extends Bar
{
    public function priv()
    {
        echo "Foo::priv\n";
    }
}
$o = new Foo;
$o->pub();
$o->priv();

// static dispatch of an inherited-but-inaccessible method falls back to the
// current scope's __call, not the named class's
class A
{
    function __call($m, $a)
    {
        echo "A::__call($m)\n";
    }
}
class B extends A
{
    function __call($m, $a)
    {
        echo "B::__call($m)\n";
    }
    function test()
    {
        A::nope1();
        parent::nope2();
    }
}
(new B)->test();
"#,
        b"Bar::priv\nFoo::priv\nB::__call(nope1)\nB::__call(nope2)\n",
        0,
    );
}

#[test]
fn property_branch_reads() {
    super::assert_php(
        super::shared::OOP_PROPERTY_BRANCH_READS,
        r#"string(5) "equal"
string(5) "equal"
string(5) "equal"
string(5) "equal"
string(5) "equal"
string(5) "equal"
Typed property CheckedProperty::$flag must not be accessed before initialization
Typed property CheckedProperty::$flag must not be accessed before initialization
string(5) "equal"
string(5) "equal"
NULL
int(50)
int(74)
int(4)
int(4)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_comparison_guards() {
    super::assert_php(
        super::shared::OOP_PROPERTY_COMPARISON_GUARDS,
        r#"array (
  0 => 'ge',
  1 => false,
  2 => 'ge',
  3 => true,
  4 => 'ge',
  5 => true,
  6 => 'ge',
  7 => false,
  8 => 'ge',
  9 => false,
  10 => 'ge',
  11 => true,
  12 => 'ge',
  13 => false,
)
array (
  0 => 'lt',
  1 => false,
  2 => 'lt',
  3 => false,
  4 => 'lt',
  5 => false,
  6 => 'lt',
  7 => false,
  8 => 'lt',
  9 => false,
  10 => 'lt',
  11 => false,
  12 => 'lt',
  13 => false,
)
array (
  0 => 'ge',
  1 => false,
  2 => 'ge',
  3 => true,
  4 => 'ge',
  5 => true,
  6 => 'ge',
  7 => false,
  8 => 'ge',
  9 => false,
  10 => 'ge',
  11 => true,
  12 => 'ge',
  13 => false,
)
magic:start
array (
  0 => 3,
  1 => 3,
  2 => 0,
)
set:start
magic:start
array (
  0 => 3,
  1 => 3,
  2 => 0,
)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_dimension_values() {
    super::assert_php(
        super::shared::OOP_PROPERTY_DIMENSION_VALUES,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
array(2) {
  [0]=>
  int(3)
  [1]=>
  int(1)
}
string(9) "reference"
removed 44
array(3) {
  [1]=>
  string(7) "updated"
  [0]=>
  int(33)
  [-1]=>
  int(44)
}
string(9) "reference"
array(3) {
  [0]=>
  int(21)
  [1]=>
  array(3) {
    [0]=>
    int(0)
    [1]=>
    int(1)
    [2]=>
    int(2)
  }
  [2]=>
  string(2) "21"
}
int(21)
int(3)
int(12)
int(4)
int(3)
int(12)
int(4)
int(5)
int(12)
int(6)
int(5)
int(12)
int(6)
int(7)
int(12)
int(8)
int(7)
int(12)
Typed property BucketHolder::$items must not be accessed before initialization
array(1) {
  [0]=>
  int(22)
}
int(3)
Cannot access private property PrivateBucket::$items
Cannot access private property PrivateBucket::$items
int(4)
Cannot access private property PrivateBucket::$items
Cannot access private property PrivateBucket::$items
int(5)
Cannot access private property PrivateBucket::$items
Cannot access private property PrivateBucket::$items
initialize
int(21)
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
}
array(3) {
  [0]=>
  int(12)
  [1]=>
  int(13)
  [2]=>
  int(2)
}
0=12
1=13
2=2
int(21)
array(3) {
  [0]=>
  &int(21)
  [1]=>
  int(13)
  [2]=>
  int(22)
}
array(3) {
  [0]=>
  int(0)
  [1]=>
  int(1)
  [2]=>
  int(2)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_hooks() {
    super::assert_php(
        r#"<?php
class Profile {
    public string $name {
        get { return ucfirst($this->name); }
        set (string $value) { $this->name = strtolower($value); }
    }
}
$p = new Profile();
$p->name = "ANN LEE";
echo $p->name, "\n";
"#,
        b"Ann lee\n",
        0,
    );
}

#[test]
fn property_hooks_by_ref_get_error() {
    super::assert_php(
        r#"<?php
// A hook supplied for an interface property is checked like any override, so
// a by-value get may not implement a by-reference one.
interface I {
    public $prop { &get; }
}

class A implements I {
    public $prop {
        get => $this->prop;
    }
}
"#,
        r#"
Fatal error: Declaration of A::$prop::get() must be compatible with & I::$prop::get() in /case.php on line 10
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn property_hooks_iteration() {
    super::assert_php(
        r#"<?php
// hooked iterator, get_object_vars scope filtering, set visibility, ref writes

class B { public mixed $p; }
class D extends B { public mixed $p { set { parent::$p::set($value); } } }
class E { public mixed $q; }
class F extends E { public mixed $q { get { return parent::$q::get(); } } }
var_dump(new D, new F);

class A {
    private $changed { get => "A"; }
    private $shadowed = "A";
    public function test() { var_dump(get_object_vars($this)); foreach ($this as $k => $v) { var_dump($k, $v); } }
}
class C extends A { public $changed { get => "C"; } }
(new C)->test();

class V { public private(set) string $s { set => $value; } }
$v = new V;
try { $v->s = "x"; } catch (Error $e) { echo $e->getMessage(), "\n"; }

class W { public $prop { set { $this->prop = &$value; } } }
$w = new W; $w->prop = 1; var_dump($w->prop);

class P { public $prop { get => (function () { return __PROPERTY__; })(); } public $direct { get => __PROPERTY__; } }
var_dump((new P)->prop, (new P)->direct);
"#,
        r#"object(D)#1 (0) {
  ["p"]=>
  uninitialized(mixed)
}
object(F)#2 (0) {
  ["q"]=>
  uninitialized(mixed)
}
array(2) {
  ["changed"]=>
  string(1) "A"
  ["shadowed"]=>
  string(1) "A"
}
string(7) "changed"
string(1) "A"
string(8) "shadowed"
string(1) "A"
Cannot modify private(set) property V::$s from global scope
int(1)
string(0) ""
string(6) "direct"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_hooks_refs() {
    super::assert_php(
        r#"<?php
// `&get` hooks, the DEBUG dump's view of the backing slots, and
// unset($o->hooked[...]) (BP_VAR_UNSET read_property).

class Backing {
    private $_prop = 42;
    public $prop { &get => $this->_prop; }
}

$b = new Backing;
// a plain read does not make the slot a reference
var_dump($b->prop, $b);
// binding one does, and the dump keeps showing it
$r = &$b->prop;
var_dump($b);
// releasing the only variable bound to it drops the reference again
unset($r);
var_dump($b);

// a get hook alone is not a reference source: var_dump shows the slot, the
// get hook's value, but never the virtual property itself
class Slots {
    public int $typed;
    public $val { get { return 7; } set { $this->val = $value; } }
    public int $backed = 3 {
        get => $this->backed * 10;
    }
}
$s = new Slots;
var_dump($s);
$s->val = 1;
var_dump($s->val, $s);

// unset($o->hooked[...]): an object result reaches offsetUnset, anything else
// is an indirect modification
class Coll implements ArrayAccess {
    public function offsetExists(mixed $o): bool { return true; }
    public function offsetGet(mixed $o): mixed { return 1; }
    public function offsetSet(mixed $o, mixed $v): void { echo "set\n"; }
    public function offsetUnset(mixed $o): void { echo "unset $o\n"; }
}
class Has {
    public function __construct(public $coll = new Coll) {}
    public $obj { get => $this->coll; }
    public array $arr = [1, 2];
    public $list { get => $this->arr; }
    public $wo { set {} }
}
$h = new Has;
unset($h->obj['x']);
foreach (['list', 'wo'] as $n) {
    try {
        unset($h->$n['x']);
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        r#"int(42)
object(Backing)#1 (1) {
  ["_prop":"Backing":private]=>
  int(42)
}
object(Backing)#1 (1) {
  ["_prop":"Backing":private]=>
  &int(42)
}
object(Backing)#1 (1) {
  ["_prop":"Backing":private]=>
  int(42)
}
object(Slots)#2 (2) {
  ["typed"]=>
  uninitialized(int)
  ["val"]=>
  NULL
  ["backed"]=>
  int(3)
}
int(7)
object(Slots)#2 (2) {
  ["typed"]=>
  uninitialized(int)
  ["val"]=>
  int(1)
  ["backed"]=>
  int(3)
}
unset x
Indirect modification of Has::$list is not allowed
Property Has::$wo is write-only
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_hooks_set_param_variance() {
    super::assert_php(
        r#"<?php
// A declared set hook's value parameter must accept the property type
// (`verify_property_hook_variance`).
class Test {
    public string|array $prop {
        set(string $prop) {}
    }
}
"#,
        r#"
Fatal error: Type of parameter $prop of hook Test::$prop::set must be compatible with property type in /case.php on line 6
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn property_hooks_set_type_error() {
    super::assert_php(
        r#"<?php
// `emit_set_hook_type_error`: an interface set hook the class does not
// implement requires the property type to be a supertype of the hook's
// value parameter.
interface I {
    public string $prop {
        set(int|string $value);
    }
}
class C implements I {
    public string $prop;
}
"#,
        r#"
Fatal error: Set type of C::$prop must be supertype of string|int (as in interface I) in /case.php on line 10
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn property_hooks_short() {
    super::assert_php(
        r#"<?php
class Price {
    public int $cents = 0 {
        get => $this->cents;
        set (int $v) { $this->cents = $v * 100; }
    }
}
$p = new Price();
$p->cents = 5;
echo $p->cents, "\n";
"#,
        b"500\n",
        0,
    );
}

#[test]
fn property_hooks_variance() {
    super::assert_php(
        r#"<?php
// A set hook's value parameter may be a supertype of the property type, and
// the check waits for classes declared later: the unresolved names keep the
// class out of early binding (num_hooked_prop_variance_checks).
interface X {}
interface Y extends X {}

class Test {
    public Y $prop {
        set(X $prop) { echo "set\n"; }
    }
}

$t = new Test;
$t->prop = new Y;
var_dump($t->prop instanceof Y);
"#,
        r#"
Fatal error: Uncaught Error: Cannot instantiate interface Y in /case.php:15
Stack trace:
#0 {main}
  thrown in /case.php on line 15
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn property_integer_operands() {
    super::assert_php(
        super::shared::OOP_PROPERTY_INTEGER_OPERANDS,
        r#"within
past
bool(true)
bool(false)
bool(false)
within
bool(false)
bool(true)
bool(false)
bool(false)
bool(true)
bool(false)
within
past
bool(true)
bool(false)
bool(false)
bool(false)
bool(true)
bool(false)
within
past
bool(true)
bool(false)
bool(false)
within
past
bool(true)
bool(false)
bool(false)
read limit
read limit
read limit
within
past
read limit
bool(true)
bool(false)
bool(false)
past
bool(false)
bool(true)
bool(false)
int(75000)
int(75000)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_integer_updates() {
    super::assert_php(
        super::shared::OOP_PROPERTY_INTEGER_UPDATES,
        r#"int(3)
int(3)
int(3)
int(6)
int(7)
int(7)
int(7)
int(7)
int(7)
int(39)
int(39)
int(2)
int(2)
int(2)
int(2)
int(34)
int(34)
int(40)
int(40)
int(41)
int(82)
int(80)
int(80)
int(80)
int(81)
int(1)
int(33)
int(33)
int(34)
int(34)
int(35)
int(3)
int(35)
int(35)
int(34)
int(34)
int(36)
int(72)
int(75)
int(75)
int(75)
int(77)
int(13)
int(45)
int(45)
int(35)
int(35)
int(37)
int(5)
int(37)
int(37)
int(46)
int(46)
int(45)
int(90)
int(94)
int(94)
int(94)
int(97)
int(1)
int(33)
int(33)
int(37)
int(37)
int(40)
int(8)
int(40)
int(40)
int(34)
int(34)
int(34)
int(68)
int(65)
int(65)
int(65)
int(70)
int(6)
int(38)
int(38)
int(38)
read
write 3
read
write 2
read
write 5
read
write 4
read
write 4
read
write 36
read
int(2)
int(2)
int(4)
int(4)
int(36)
int(36)
string(3) "123"
int(123)
int(123)
int(11)
int(43)
int(43)
int(2)
TypeError
int(9223372036854775807)
Error
int(2)
int(9223372036854775807)
float(9.223372036854776E+18)
Undefined property: LooseTally::$count
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_object_types() {
    super::assert_php(
        super::shared::OOP_PROPERTY_OBJECT_TYPES,
        b"stored TaggedValue\nstored TaggedValue\nstored PlainValue\nstored PlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nstored TaggedValue\nCannot assign null to property TypedHolder::$item of type Receivable\nTaggedValue\nCannot assign int to property TypedHolder::$item of type Receivable\nTaggedValue\nstored TaggedValue\nstored TaggedValue\nstored TaggedValue\nCannot assign PlainValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign PlainValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign OtherValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign OtherValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nstored TaggedValue\nstored null\nstored int\nstored TaggedValue\nstored TaggedValue\nstored TaggedValue\nstored PlainValue\nstored PlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nstored TaggedValue\nCannot assign null to property TypedHolder::$item of type Receivable\nTaggedValue\nCannot assign int to property TypedHolder::$item of type Receivable\nTaggedValue\nstored TaggedValue\nstored TaggedValue\nstored TaggedValue\nCannot assign PlainValue to property OtherHolder::$item of type Tagged\nTaggedValue\nCannot assign PlainValue to property OtherHolder::$item of type Tagged\nTaggedValue\nstored OtherValue\nstored OtherValue\nstored TaggedValue\nCannot assign null to property OtherHolder::$item of type Tagged\nTaggedValue\nCannot assign int to property OtherHolder::$item of type Tagged\nTaggedValue\nstored TaggedValue\nstored TaggedValue\nstored TaggedValue\nCannot assign PlainValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign PlainValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign OtherValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nCannot assign OtherValue to property NarrowHolder::$item of type (Receivable&Tagged)|int|null\nTaggedValue\nstored TaggedValue\nstored null\nstored int\nstored TaggedValue\nstored TaggedValue\nstored TaggedValue\nstored PlainValue\nstored PlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nPlainValue\nstored TaggedValue\nCannot assign null to property TypedHolder::$item of type Receivable\nTaggedValue\nCannot assign int to property TypedHolder::$item of type Receivable\nTaggedValue\nstored TaggedValue\nstored PlainValue\nstored PlainValue\nstored TaggedValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nTaggedValue\nCannot assign OtherValue to property TypedHolder::$item of type Receivable\nTaggedValue\nstored PlainValue\nCannot assign PlainValue to reference held by property OtherHolder::$item of type Tagged\nTaggedValue\nCannot assign PlainValue to reference held by property OtherHolder::$item of type Tagged\nTaggedValue\nbool(true)\nint(123)\nstored PlainValue\nbool(true)\nupper small large \nupper small large \nlower small large \nlower small large \nlower small large \nlower small large \nupper large \nread rank\nread rank\nupper read rank\nread rank\nlarge \nTyped property Ranked::$rank must not be accessed before initialization\nint(50001)\nint(50001)\narray(4) {\n  [0]=>\n  bool(false)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n  [3]=>\n  bool(false)\n}\narray(4) {\n  [0]=>\n  bool(false)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n  [3]=>\n  bool(false)\n}\narray(4) {\n  [0]=>\n  bool(true)\n  [1]=>\n  bool(false)\n  [2]=>\n  bool(false)\n  [3]=>\n  bool(true)\n}\narray(4) {\n  [0]=>\n  bool(false)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n  [3]=>\n  bool(false)\n}\narray(4) {\n  [0]=>\n  bool(true)\n  [1]=>\n  bool(false)\n  [2]=>\n  bool(false)\n  [3]=>\n  bool(true)\n}\nread rank\nread rank\nread rank\nread rank\narray(4) {\n  [0]=>\n  bool(false)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n  [3]=>\n  bool(true)\n}\narray(4) {\n  [0]=>\n  bool(false)\n  [1]=>\n  bool(true)\n  [2]=>\n  bool(true)\n  [3]=>\n  bool(true)\n}\n",
        0,
    );
}

#[test]
fn property_reference_release() {
    super::assert_php(
        super::shared::OOP_PROPERTY_REFERENCE_RELEASE,
        r#"integer required
int(7)
string accepted
string(4) "text"
integer required
int(7)
string accepted
string(4) "text"
integer required
int(7)
string accepted
string(4) "text"
integer required
integer required
string accepted
union still active
array(0) {
}
integer required
integer required
string accepted
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_return_types() {
    super::assert_php(
        r#"<?php
class A {
    public int $count = 0;
    public string $name = "";
    public ?int $opt = null;
    public function bump(): int { return ++$this->count; }
    public function label(): string { return $this->name . ":" . $this->count; }
    public function fail(): int { return "no"; }
}
$a = new A();
$a->name = "test";
echo $a->bump(), "|", $a->label(), "\n";
try { $a->count = "x"; } catch (TypeError $e) { echo "prop type caught\n"; }
try { $a->fail(); } catch (TypeError $e) { echo "return type caught\n"; }
"#,
        b"1|test:1\nprop type caught\nreturn type caught\n",
        0,
    );
}

#[test]
fn property_rhs_exception() {
    super::assert_php(
        super::shared::OOP_PROPERTY_RHS_EXCEPTION,
        r#"OpenValue
Exception warning
array(1) {
  ["v"]=>
  NULL
}
Exception warning
array(1) {
  ["v"]=>
  NULL
}
NullableValue
Exception warning
array(1) {
  ["v"]=>
  NULL
}
Exception warning
array(1) {
  ["v"]=>
  NULL
}
NumberValue
Exception warning
array(1) {
  ["v"]=>
  int(4)
}
Exception warning
array(1) {
  ["v"]=>
  int(3)
}
RestrictedValue
Error warning
array(1) {
  ["v"]=>
  int(4)
}
Error Cannot modify private(set) property RestrictedValue::$v from global scope
Error warning
array(1) {
  ["v"]=>
  int(4)
}
LockedValue
Error warning
array(1) {
  ["v"]=>
  int(4)
}
Error Cannot modify readonly property LockedValue::$v
Error warning
array(1) {
  ["v"]=>
  int(4)
}
HookValue
Exception warning
array(1) {
  ["v"]=>
  int(4)
}
hook
Exception warning
array(1) {
  ["v"]=>
  int(3)
}
MagicValue
Exception warning
array(0) {
}
magic
Exception warning
array(0) {
}
stdClass
Exception warning
array(1) {
  ["v"]=>
  NULL
}
Exception warning
array(1) {
  ["v"]=>
  NULL
}
Exception warning
NULL
TypeError warning
int(7)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_source_owners() {
    super::assert_php(
        super::shared::OOP_PROPERTY_SOURCE_OWNERS,
        b"protected\nint(3)\nreleased\nprotected\nint(3)\nreleased\nprotected\nint(3)\nreleased\n",
        0,
    );
}

#[test]
fn pure_property_dimension_write() {
    super::assert_php(
        r#"<?php
class PropertyWriteTarget {
    public array $items = [0];
}

$object = new PropertyWriteTarget;
for ($i = 0; $i < 4; $i++) {
    $object->items[0] = $i;
}
var_dump($object->items);

$alias =& $object->items;
for ($i = 0; $i < 2; $i++) {
    $alias[0] = $i + 5;
}
var_dump($object->items, $alias);
"#,
        b"array(1) {\n  [0]=>\n  int(3)\n}\narray(1) {\n  [0]=>\n  int(6)\n}\narray(1) {\n  [0]=>\n  int(6)\n}\n",
        0,
    );
}

#[test]
fn request_class_lifetime() {
    super::assert_php(
        super::shared::OOP_REQUEST_CLASS_LIFETIME,
        b"array(0) {\n}\nbool(true)\nshutdown 1 A\ndestructor 1 A\n",
        0,
    );
}

#[test]
fn restrict_globals_assign_ref() {
    super::assert_php(
        r#"<?php
// compile_assign_ref: $GLOBALS cannot be a reference source.
$var = [];
$var =& $GLOBALS;
"#,
        b"\nFatal error: Cannot acquire reference to $GLOBALS in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn restrict_globals_foreach() {
    super::assert_php(
        r#"<?php
// emit_assign_znode: $GLOBALS cannot be a foreach target.
foreach ([1] as $GLOBALS) {}
"#,
        r#"
Fatal error: $GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn restrict_globals_foreach_ref() {
    super::assert_php(
        r#"<?php
// emit_assign_ref_znode: $GLOBALS cannot be a by-ref foreach target.
foreach ([1] as &$GLOBALS) {}
"#,
        r#"
Fatal error: $GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn restrict_globals_unset() {
    super::assert_php(
        r#"<?php
// ensure_writable_variable: $GLOBALS is not a writable variable.
unset($GLOBALS);
"#,
        r#"
Fatal error: $GLOBALS can only be modified using the $GLOBALS[$name] = $value syntax in /case.php on line 3
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn static_cell_location_reentry() {
    super::assert_php(
        super::shared::OOP_STATIC_CELL_LOCATION_REENTRY,
        r#"Implicit conversion from float 1.5 to int loses precision
array(0) {
}
array(1) {
  ["handler"]=>
  int(11)
}
Array to string conversion
string(10) "startArray"
int(5)
int(5)
array(1) {
  ["handler"]=>
  int(13)
}
string(11) "replacement"
string(7) "cleanup"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn static_property_cache() {
    super::assert_php(
        super::shared::OOP_STATIC_PROPERTY_CACHE,
        r#"string(5) "empty"
Typed static property StaticBase::$n must not be accessed before initialization
string(5) "empty"
Typed static property StaticBase::$n must not be accessed before initialization
int(2)
int(2)
int(2)
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(0)
}
array(2) {
  [0]=>
  int(0)
  [1]=>
  int(1)
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(2)
}
array(2) {
  [0]=>
  int(2)
  [1]=>
  int(3)
}
array(2) {
  [0]=>
  int(4)
  [1]=>
  int(4)
}
int(7)
int(8)
int(3)
int(42)
int(42)
Cannot assign string to property StaticBase::$n of type int
int(42)
int(43)
string(7) "initial"
string(7) "initial"
Cannot access private property StaticBase::$secret
string(7) "initial"
NULL
NULL
Cannot access private property StaticBase::$secret
NULL
NULL
NULL
Cannot modify private(set) property StaticBase::$restricted from global scope
NULL
int(4)
int(2)
string(7) "cleanup"
Accessing static trait property StaticTrait::$v is deprecated, it should only be accessed on a class using the trait
Accessing static trait property StaticTrait::$v is deprecated, it should only be accessed on a class using the trait
int(0)
Accessing static trait property StaticTrait::$v is deprecated, it should only be accessed on a class using the trait
Accessing static trait property StaticTrait::$v is deprecated, it should only be accessed on a class using the trait
int(1)
load StaticAlias
int(0)
int(0)
int(1)
int(1)
"#.as_bytes(),
        0,
    );
}

#[test]
fn static_trait_method_deprecated() {
    super::assert_php(
        r#"<?php
// Calling a static method on the trait itself is deprecated, and the message
// names the trait. A throwing error handler aborts the call before any
// "undefined method" error (object_handlers.c:2070).
set_error_handler(function (int $errno, string $errstr) {
    throw new ErrorException($errstr, 0, $errno);
});

trait Foo {
    public static function bar() {
        return 'bar';
    }
    public static function __callStatic($method, $args) {
        return $method;
    }
}

try {
    Foo::bar();
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}

try {
    Foo::missing();
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}

restore_error_handler();
// a class that uses the trait calls it normally
class Uses {
    use Foo;
}
var_dump(Uses::bar());
"#,
        r#"Calling static trait method Foo::bar is deprecated, it should only be called on a class using the trait
Calling static trait method Foo::missing is deprecated, it should only be called on a class using the trait
string(3) "bar"
"#.as_bytes(),
        0,
    );
}

#[test]
fn temporary_location_cleanup() {
    super::assert_php(
        super::shared::OOP_TEMPORARY_LOCATION_CLEANUP,
        r#"set plain 7
drop plain
get compound
set compound 7
drop compound
get increment
Indirect modification of overloaded element of TemporaryLocationInner has no effect
int(6)
drop increment
done
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn temporary_property_assignment() {
    super::assert_php(
        super::shared::OOP_TEMPORARY_PROPERTY_ASSIGNMENT,
        r#"int(1)
int(2)
int(3)
Cannot assign string to property TempHolder::$number of type int
int(3)
int(4)
int(5)
set 7
int(9)
1
2
shared
4
drop shared
drop unique
stored
int(21)
int(22)
int(22)
int(23)
int(23)
int(24)
int(23)
float(9.223372036854776E+18)
float(2.5)
int(4)
int(26)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn tostring_by_ref_return() {
    super::assert_php(
        r#"<?php
// std_cast_object_tostring unwraps a reference returned from __toString
// before checking it is a string.
class C {
    private $field = "my string";
    public function &__toString(): string {
        return $this->field;
    }
}
echo new C, "\n";

class D {
    public function __toString(): string {
        return "plain";
    }
}
echo new D, "\n";
"#,
        b"my string\nplain\n",
        0,
    );
}

#[test]
fn tostring_implicit_return() {
    super::assert_php(
        r#"<?php
// An untyped __toString is compiled as `: string` (compile_params'
// fallback_return_type): falling off the end is "none returned", a wrong
// value is a TypeError, and Reflection reports the implicit `string`.
class A { function __toString() {} }
class B { function __toString() { return 42; } }
class C { function __toString() { return null; } }
class D { function __toString() { return "ok"; } }
class E { function __toString() { return []; } }
foreach (['A', 'B', 'C', 'D', 'E'] as $c) {
    try {
        var_dump((string) new $c);
    } catch (TypeError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
$m = new ReflectionMethod('A', '__toString');
var_dump($m->hasReturnType(), (string) $m->getReturnType());
var_dump(new A instanceof Stringable);
"#,
        r#"TypeError: A::__toString(): Return value must be of type string, none returned
string(2) "42"
TypeError: C::__toString(): Return value must be of type string, null returned
string(2) "ok"
TypeError: E::__toString(): Return value must be of type string, array returned
bool(true)
string(6) "string"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn trait_abstract_requirement() {
    super::assert_php(
        r#"<?php
// A trait's abstract method is a requirement. When an inherited method already
// satisfies it, that inherited method stays and the abstract never reaches the
// class (inheritance.c:2384).
class A {
    protected function test() {
        throw new Exception('unreachable');
    }
}

class B extends A {
    protected function test() {
        echo __METHOD__, "\n";
    }
}

trait T {
    protected abstract function test();
}

class C extends B {
    use T;
}

(new C)->test();

// an unimplemented requirement still makes the class abstract
trait U {
    abstract public function missing();
}
class D extends B {
    use U;
}
"#,
        r#"
Fatal error: Uncaught Error: Call to protected method B::test() from global scope in /case.php:25
Stack trace:
#0 {main}
  thrown in /case.php on line 25
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn trait_abstract_satisfied() {
    super::assert_php(
        super::shared::OOP_TRAIT_ABSTRACT_SATISFIED,
        b"own ok\ninherited ok\nself ok\ninsteadof ok\npartial abstract\ndone\n",
        0,
    );
}

#[test]
fn trait_abstract_signature() {
    super::assert_php(
        r#"<?php
// A trait's abstract method is a requirement the method that ends up in the
// class must satisfy: its signature (`add_trait_method`), and an inherited
// method counts as an implementation. `self` in the trait resolves to the using
// class for the check and for the message.
trait Types {
    abstract public function f(int $a, string $b);
}
class BadTypes {
    use Types;
    public function f(array $a, object $b) {}
}

trait Staticness {
    abstract public static function g(int $a);
}
class BadStatic {
    use Staticness;
    public function g(int $a) {}
}

trait SelfType {
    abstract private function h(self $x): self;
}
class BadSelf {
    use SelfType;
    private function h(int $x): int {}
}

trait Params {
    abstract public function k(int $a);
}
class BadParams {
    use Params;
    public function k(int $a, int $b = 0) {}
}
"#,
        r#"
Fatal error: Declaration of BadTypes::f(array $a, object $b) must be compatible with Types::f(int $a, string $b) in /case.php on line 11
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn trait_autoload_order() {
    super::assert_php(
        super::shared::OOP_TRAIT_AUTOLOAD_ORDER,
        r#"load DeferredParent
load DeferredTrait
load SecondTrait
load DeferredInterface
42
DeferredTrait,SecondTrait,DeferredTrait
load FailingTrait
failed trait
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn trait_member_conflicts() {
    super::assert_php(
        r#"<?php
// A trait's property must match, value included, a property the class already
// declares; two traits' definitions must match each other. Constants follow the
// same rule with visibility/finality, type and value.
trait Props {
    public $shared = 'trait';
}
class PropertyValueDiffers {
    use Props;
    public $shared = 'class';
}

trait PropsA {
    public int $typed = 1;
}
trait PropsB {
    public string $typed = 'x';
}
class PropertyTypeDiffers {
    use PropsA, PropsB;
}

trait Consts {
    public const VALUE = 1;
}
class ConstantValueDiffers {
    use Consts;
    private const VALUE = 1;
}

// identical declarations compose fine
trait SameA {
    public $same = 1;
}
trait SameB {
    public $same = 1;
}
class Same {
    use SameA, SameB;
}
echo (new Same)->same, "\n";

// an inherited property is shadowed, not a conflict
class Base {
    public $prop = 1;
}
trait Shadowing {
    public $prop = 2;
}
class Shadowed extends Base {
    use Shadowing;
}
echo (new Shadowed)->prop, "\n";
"#,
        r#"
Fatal error: PropertyValueDiffers and Props define the same property ($shared) in the composition of PropertyValueDiffers. However, the definition differs and is considered incompatible. Class was composed in /case.php on line 8
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn trait_rule_errors() {
    super::assert_php(
        r#"<?php
// A trait's `as`/`insteadof` rules are validated: the named class must be a
// used trait, the named method must exist, and a visibility-only alias on a
// missing method is its own message.
trait T {
    public function bar() {}
    public function kept() {}
}

// a missing method under a new name is an alias error
class AliasMissing {
    use T {
        missing as renamed;
    }
}

// a visibility-only alias on a missing method
class ModifiersMissing {
    use T {
        missing as protected;
    }
}

// an `insteadof` preference for a method the trait does not have
trait Hollow {}
class PrecedenceMissing {
    use Hollow, T {
        Hollow::bar insteadof T;
    }
}

// a class that is not a trait cannot appear in a rule
class NotATrait {}
class NotATraitRule {
    use T {
        bar as keptAlias;
        NotATrait::bar as other;
    }
}

// an unqualified alias that both traits define is ambiguous
trait Left {
    public function both() {}
}
trait Right {
    public function both() {}
}
class Ambiguous {
    use Left, Right {
        both as twice;
    }
}
"#,
        r#"
Fatal error: An alias (renamed) was defined for method missing(), but this method does not exist in /case.php on line 11
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn traits() {
    super::assert_php(super::shared::OOP_TRAITS, b"start | done\n", 0);
}

#[test]
fn typed_getter_values() {
    super::assert_php(
        super::shared::OOP_TYPED_GETTER_VALUES,
        r#"int(0)
int(1)
int(2)
int(3)
int(4)
int(12)
int(1)
int(0)
int(1)
int(1)
int(1)
int(2)
int(1)
int(3)
int(1)
int(4)
int(1)
int(5)
int(1)
int(6)
int(1)
int(7)
int(1)
int(8)
int(1)
int(9)
int(71)
int(9)
hook
int(72)
int(9)
int(1)
int(2)
int(3)
int(4)
int(52)
TypedRow::read(): Return value must be of type int, array returned
unused error
int(6)
NULL
string(2) "ab"
string(2) "cd"
bool(false)
string(1) "1"
TypedRow::maybe(): Return value must be of type string|false|null, array returned
string(2) "ok"
string(3) "int"
string(3) "int"
string(3) "int"
string(3) "int"
string(8) "stdClass"
string(3) "int"
TypedRow::union(): Return value must be of type stdClass|int, array returned
string(3) "int"
int(42)
string(2) "42"
Undefined property: TypedRow::$value
TypedRow::read(): Return value must be of type int, null returned
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_magic_get() {
    super::assert_php(
        r#"<?php
// A `__get` that answers a read of an unset typed property must return a
// value the declared type accepts, and a near-miss builtin spelling in a
// signature warns instead of silently naming a class.

class Foo {
    public int $bar;
    public function __get($name) { return "violate"; }
}
$foo = new Foo;
$foo->bar = "1";
unset($foo->bar);
try { var_dump($foo->bar); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

class Ok {
    public int $bar = 1;
    public function __get($name) { return 5; }
}
$ok = new Ok;
unset($ok->bar);
var_dump($ok->bar);

function confusable(integer $x) { return $x; }
function confusable2(double $x) { return $x; }
function confusable3(boolean $x) { return $x; }
function confusable4(resource $x) { return $x; }

// a weakly coercible __get result is converted, not rejected
class Coerce {
    public int $v;
    public function __get($n) { return "42"; }
}
$c2 = new Coerce;
unset($c2->v);
var_dump($c2->v);
"#,
        r#"
Warning: "integer" will be interpreted as a class name. Did you mean "int"? Write "\integer" to suppress this warning in /case.php on line 23

Warning: "double" will be interpreted as a class name. Did you mean "float"? Write "\double" to suppress this warning in /case.php on line 24

Warning: "boolean" will be interpreted as a class name. Did you mean "bool"? Write "\boolean" to suppress this warning in /case.php on line 25

Warning: "resource" is not a supported builtin type and will be interpreted as a class name. Write "\resource" to suppress this warning in /case.php on line 26
Value of type string returned from Foo::__get() must be compatible with unset property Foo::$bar of type int
int(5)
int(42)
"#.as_bytes(),
        0,
    );
}

#[test]
fn typed_method_receivers() {
    super::assert_php(
        super::shared::OOP_TYPED_METHOD_RECEIVERS,
        r#"int(1)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverBase returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverBase returned
int(99)
int(2)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverBase returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverBase returned
int(99)
int(3)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverBase returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverBase returned
int(99)
int(4)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverBase returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverBase returned
int(99)
int(77)
bool(true)
int(7)
bool(true)
int(11)
bool(true)
int(11)
bool(false)
int(-1)
bool(false)
int(-1)
bool(false)
int(-1)
int(1)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverChild returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverChild returned
int(99)
int(2)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverChild returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverChild returned
int(99)
int(3)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverChild returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverChild returned
int(99)
int(4)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
ReceiverBase::invalid(): Return value must be of type stdClass, ReceiverChild returned
ReceiverBase::wrongSetter(): Return value must be of type stdClass, ReceiverChild returned
int(99)
int(77)
bool(true)
int(7)
bool(true)
int(11)
bool(true)
int(11)
bool(false)
int(-1)
bool(false)
int(-1)
bool(false)
int(-1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_prop_ref() {
    super::assert_php(
        r#"<?php
class C {
    public int $i;
    public ?string $s;
    public string $str = "x";
}

$c = new C();

// assigning a reference to an uninitialized typed property initializes it
$v = 5;
$c->i = &$v;
var_dump($c->i);
$v = 7;
var_dump($c->i);
var_dump($c->i === $v);

// nullable property may be referenced while uninitialized
$n = null;
$c->s = &$n;
var_dump($c->s);

// the type is enforced on the reference, not just the property
try {
    $n = 42;
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// an initialized property keeps its type through the reference
$w = "y";
$c->str = &$w;
$w = 1;
var_dump($c->str);

class D { public int $i; }
$d = new D();
try {
    $x = 1;
    $d->i = &$x;
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
"#,
        b"int(5)\nint(7)\nbool(true)\nNULL\nstring(1) \"1\"\n",
        0,
    );
}

#[test]
fn typed_property_append_matrix() {
    super::assert_php(
        super::shared::OOP_TYPED_PROPERTY_APPEND_MATRIX,
        r#"i/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$i of type int /case.php:26 [false,false,[]]
i/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$i of type int /case.php:27 [false,false,[]]
i/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$i of type int /case.php:26 [false,false,[]]
i/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$i of type int /case.php:27 [false,false,[]]
s/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$s of type string /case.php:26 [false,false,[]]
s/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$s of type string /case.php:27 [false,false,[]]
s/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$s of type string /case.php:26 [false,false,[]]
s/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$s of type string /case.php:27 [false,false,[]]
b/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$b of type bool /case.php:26 [false,false,[]]
b/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$b of type bool /case.php:27 [false,false,[]]
b/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$b of type bool /case.php:26 [false,false,[]]
b/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$b of type bool /case.php:27 [false,false,[]]
object/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$object of type stdClass /case.php:26 [false,false,[]]
object/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$object of type stdClass /case.php:27 [false,false,[]]
object/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$object of type stdClass /case.php:26 [false,false,[]]
object/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$object of type stdClass /case.php:27 [false,false,[]]
access/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$access of type ArrayAccess /case.php:26 [false,false,[]]
access/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$access of type ArrayAccess /case.php:27 [false,false,[]]
access/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$access of type ArrayAccess /case.php:26 [false,false,[]]
access/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$access of type ArrayAccess /case.php:27 [false,false,[]]
nullable/initial/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:26 [false,false,[]]
nullable/initial/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:27 [false,false,[]]
nullable/unset/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:26 [false,false,[]]
nullable/unset/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:27 [false,false,[]]
nullable/null/append TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:26 [true,false,{"nullable":null}]
nullable/null/index TypeError Cannot auto-initialize an array inside property AppendMatrix::$nullable of type ?int /case.php:27 [true,false,{"nullable":null}]
a/initial/append [true,true,{"a":[7]}]
a/initial/index [true,true,{"a":[7]}]
a/unset/append [true,true,{"a":[7]}]
a/unset/index [true,true,{"a":[7]}]
union/initial/append [true,true,{"union":[7]}]
union/initial/index [true,true,{"union":[7]}]
union/unset/append [true,true,{"union":[7]}]
union/unset/index [true,true,{"union":[7]}]
iterable/initial/append [true,true,{"iterable":[7]}]
iterable/initial/index [true,true,{"iterable":[7]}]
iterable/unset/append [true,true,{"iterable":[7]}]
iterable/unset/index [true,true,{"iterable":[7]}]
any/initial/append [true,true,{"any":[7]}]
any/initial/index [true,true,{"any":[7]}]
any/unset/append [true,true,{"any":[7]}]
any/unset/index [true,true,{"any":[7]}]
any/null/append [true,true,{"any":[7]}]
any/null/index [true,true,{"any":[7]}]
"#.as_bytes(),
        0,
    );
}

#[test]
fn typed_property_comparisons() {
    super::assert_php(
        super::shared::OOP_TYPED_PROPERTY_COMPARISONS,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
Typed property TypedCheck::$flag must not be accessed before initialization
Typed property TypedCheck::$flag must not be accessed before initialization
bool(false)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn typed_property_uninitialized_append() {
    super::assert_php(
        super::shared::OOP_TYPED_PROPERTY_UNINITIALIZED_APPEND,
        r#"type
bool(false)
TypeError Cannot auto-initialize an array inside property TypedAppendRegression::$value of type int /case.php:21
array(5) {
  [0]=>
  string(9) "construct"
  [1]=>
  string(3) "rhs"
  [2]=>
  string(8) "destruct"
  [3]=>
  string(15) "catch:TypeError"
  [4]=>
  string(7) "finally"
}
array(0) {
}
bool(false)
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn undefined_var_property_write() {
    super::assert_php(
        r#"<?php
// A plain BP_VAR_W property write on an undefined variable creates null
// silently (_get_zval_ptr_cv); the read-write form used by compound
// assignment reports the variable. Either way the error names the property.
try {
    $n->a = 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($n);
unset($n);
try {
    $n->a += 1;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"Attempt to assign property "a" on null

Warning: Undefined variable $n in /case.php on line 10
NULL

Warning: Undefined variable $n in /case.php on line 13
Attempt to assign property "a" on null
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unset_cast_const_expr() {
    super::assert_php(
        r#"<?php
// eval_const_expr rejects the (unset) cast in a constant expression
class C {
    public $p = (unset) C::class;
}
"#,
        b"\nFatal error: The (unset) cast is no longer supported in /case.php on line 4\nStack trace:\n#0 {main}\n",
        255,
    );
}

#[test]
fn unset_declared_property() {
    super::assert_php(
        r#"<?php
// unset() on a declared property: the slot is cleared, a typed property still
// reports as uninitialized (var_dump and reads), an untyped one is undefined.
class Typed
{
    public string $name = "x";
    public int $n;
}
$o = new Typed;
unset($o->name);
var_dump($o);
var_dump(isset($o->name));
try {
    var_dump($o->name);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

class Untyped
{
    public $name = "x";
}
$u = new Untyped;
unset($u->name);
var_dump($u);
var_dump($u->name);

class Magic
{
    public string $name;
    function __get($n)
    {
        return "magic:$n";
    }
}
$m = new Magic;
unset($m->name);
var_dump($m->name);
"#,
        r#"object(Typed)#1 (0) {
  ["name"]=>
  uninitialized(string)
  ["n"]=>
  uninitialized(int)
}
bool(false)
Typed property Typed::$name must not be accessed before initialization
object(Untyped)#3 (0) {
}

Warning: Undefined property: Untyped::$name in /case.php on line 26
NULL
string(10) "magic:name"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn variadic_compat_byref() {
    super::assert_php(
        r#"<?php
// The variadic parameter takes part in the implementation check.
interface DB {
    public function query($query, &...$params);
}

class MySQL implements DB {
    public function query($query, ...$params) { }
}
"#,
        r#"
Fatal error: Declaration of MySQL::query($query, ...$params) must be compatible with DB::query($query, &...$params) in /case.php on line 8
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn variadic_compat_type() {
    super::assert_php(
        r#"<?php
// The variadic parameter's type is contravariant like any other.
interface DB {
    public function query($query, string ...$params);
}

class MySQL implements DB {
    public function query($query, int ...$params) { }
}
"#,
        r#"
Fatal error: Declaration of MySQL::query($query, int ...$params) must be compatible with DB::query($query, string ...$params) in /case.php on line 8
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn variance_linking() {
    super::assert_php(
        r#"<?php
// Return-type variance in the class-linking check: `static` accepts a class
// type that the child's own scope satisfies, and a class satisfies `object`.
interface Shape {
    public function copy(): static;
    public function shrink(): object;
}
abstract class Base {
    abstract public function make(): static;
}
final class Star implements Shape {
    public function copy(): self { return $this; }
    public function shrink(): self { return $this; }
}
final class Sub extends Base {
    public function make(): self { return $this; }
}
var_dump(get_class((new Star)->copy()));
var_dump(get_class((new Star)->shrink()));
var_dump(get_class((new Sub)->make()));

// an interface inherited through another interface still counts
interface Parent2 {
    public function id(): int;
}
interface Child2 extends Parent2 {
}
final class Impl2 implements Child2 {
    public function id(): int { return 7; }
}
var_dump((new Impl2)->id());
"#,
        b"string(4) \"Star\"\nstring(4) \"Star\"\nstring(3) \"Sub\"\nint(7)\n",
        0,
    );
}

#[test]
fn visibility() {
    super::assert_php(
        r#"<?php
class A {
    public function pub() { return "pub"; }
    protected function prot() { return "prot"; }
    private function priv() { return "priv"; }
    public function callAll(): string {
        return $this->pub() . $this->prot() . $this->priv();
    }
    private int $secret = 1;
    public function readSecret(): int { return $this->secret; }
}
$a = new A();
echo $a->pub(), "|", $a->callAll(), "|", $a->readSecret(), "\n";
try { $a->prot(); } catch (Error $e) { echo "prot blocked\n"; }
try { $a->priv(); } catch (Error $e) { echo "priv blocked\n"; }
try { $a->secret = 5; } catch (Error $e) { echo "prop blocked\n"; }
class B extends A {
    public function useProt(): string { return $this->prot(); }
}
echo (new B())->useProt(), "\n";
"#,
        b"pub|pubprotpriv|1\nprot blocked\npriv blocked\nprop blocked\nprot\n",
        0,
    );
}
