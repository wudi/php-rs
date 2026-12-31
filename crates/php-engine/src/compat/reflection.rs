#[test]
fn attribute_filters() {
    super::assert_php(
        r#"<?php
// getAttributes() name/IS_INSTANCEOF filtering and newInstance() target checks
#[Attribute(Attribute::TARGET_FUNCTION)]
class F {}

#[Attribute(Attribute::TARGET_METHOD)]
class M {}

interface I {}
#[Attribute(Attribute::TARGET_ALL)]
class Sub implements I {}

class C {
    #[F]
    #[M]
    public function m() {}
}

#[F]
#[M]
#[Sub]
function f() {}

$r = new ReflectionFunction('f');
var_dump(count($r->getAttributes()));
var_dump(count($r->getAttributes('F')));
var_dump(count($r->getAttributes('f')));
var_dump(count($r->getAttributes('Nope')));
var_dump(count($r->getAttributes(I::class, ReflectionAttribute::IS_INSTANCEOF)));
var_dump(count($r->getAttributes('F', 1)));

try {
    $r->getAttributes('F', 4);
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}

$rm = new ReflectionMethod(C::class, 'm');
var_dump(count($rm->getAttributes('M')));
var_dump(count($rm->getAttributes(I::class, ReflectionAttribute::IS_INSTANCEOF)));

function test(string $attributeClass, $value) {
    try {
        var_dump((new ReflectionFunction($value))->getAttributes($attributeClass)[0]->newInstance());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

$m = [new C(), 'm'](...);
$fn = f(...);

test(F::class, $fn);
test(M::class, $fn);
test(F::class, $m);
test(M::class, $m);
"#,
        r#"int(3)
int(1)
int(1)
int(0)
int(1)

Fatal error: Uncaught ValueError: ReflectionFunctionAbstract::getAttributes(): Argument #2 ($flags) must be a valid attribute filter flag in /case.php:30
Stack trace:
#0 /case.php(30): ReflectionFunctionAbstract->getAttributes('F', 1)
#1 {main}
  thrown in /case.php on line 30
"#.as_bytes(),
        255,
    );
}

#[test]
fn attribute_named_arguments() {
    super::assert_php(
        r#"<?php
#[Attribute]
class RequiredArgument {
    public function __construct(public string $name) {}
    public function __destruct() { echo "required destructor\n"; }
}

#[Attribute]
class OptionalArgument {
    public function __construct(public string $name = 'default') {}
    public function __destruct() { echo "optional destructor\n"; }
}

#[Attribute]
class VariadicArguments {
    public function __construct(string $name, ...$rest) {
        var_dump($name, $rest);
    }
}

#[RequiredArgument(typo: 'value')]
#[OptionalArgument(Name: 'value')]
#[VariadicArguments('value', rest: 2, other: 3)]
class Annotated {}

foreach ((new ReflectionClass(Annotated::class))->getAttributes() as $attribute) {
    try {
        $attribute->newInstance();
    } catch (Error $error) {
        echo $error->getMessage(), "\n";
    }
}
"#,
        r#"Unknown named parameter $typo
Unknown named parameter $Name
string(5) "value"
array(2) {
  ["rest"]=>
  int(2)
  ["other"]=>
  int(3)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn attribute_new_instance() {
    super::assert_named_php(
        "/attribute_new_instance.php",
        r#"<?php
// ReflectionAttribute::newInstance() constructs the attribute with its
// positional and named arguments; `#[\Deprecated]` is a real internal class.
#[\Attribute]
class WithCtor {
    public function __construct(public string $a = 'd', public ?string $b = null) {}
}
#[\Attribute]
class Boom {
    public function __construct() {
        throw new Exception('Test');
    }
}
class Src {
    #[WithCtor('x', b: 'y')]
    public function m() {}
    #[Boom]
    public function n() {}
}
$m = new ReflectionMethod(Src::class, 'm');
var_dump($m->getAttributes()[0]->newInstance());
function boom() {
    try {
        (new ReflectionMethod(Src::class, 'n'))->getAttributes()[0]->newInstance();
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
        foreach ($e->getTrace() as $f) {
            echo $f['function'], ' @ ', basename($f['file']), ':', $f['line'], "\n";
        }
    }
}
boom();
var_dump(new Deprecated(message: 'm', since: '1.2'));
var_dump(new Deprecated());
var_dump(new NoDiscard('keep'));
var_dump(new Attribute(3));
"#,
        r#"object(WithCtor)#3 (2) {
  ["a"]=>
  string(1) "x"
  ["b"]=>
  string(1) "y"
}
Test
__construct @ attribute_new_instance.php:17
newInstance @ attribute_new_instance.php:24
boom @ attribute_new_instance.php:32
object(Deprecated)#4 (2) {
  ["message"]=>
  string(1) "m"
  ["since"]=>
  string(3) "1.2"
}
object(Deprecated)#4 (2) {
  ["message"]=>
  NULL
  ["since"]=>
  NULL
}
object(NoDiscard)#4 (1) {
  ["message"]=>
  string(4) "keep"
}
object(Attribute)#4 (1) {
  ["flags"]=>
  int(3)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn attribute_new_is_lazy() {
    super::assert_php(
        r#"<?php
// A `new` inside an attribute argument allocates nothing until the attribute
// is asked for its arguments, so object handles keep PHP's numbering
#[Attribute]
class MyAttribute {
    public function __construct(public $x, public $y) {}
}

#[MyAttribute(null, new stdClass)]
class Test1 {}

$rc = new ReflectionClass(Test1::class);
$ra = $rc->getAttributes()[0];
$args1 = $ra->getArguments();
$obj1 = $ra->newInstance();
var_dump($args1, $obj1);

// fresh instances each time
$args2 = $ra->getArguments();
$obj2 = $ra->newInstance();
var_dump($args1[1] !== $args2[1]);
var_dump($obj1->y !== $obj2->y);

#[MyAttribute(y: new stdClass, x: null)]
class Test2 {}

$ra = (new ReflectionClass(Test2::class))->getAttributes()[0];
var_dump($ra->getArguments(), $ra->newInstance());
"#,
        r#"array(2) {
  [0]=>
  NULL
  [1]=>
  object(stdClass)#3 (0) {
  }
}
object(MyAttribute)#5 (2) {
  ["x"]=>
  NULL
  ["y"]=>
  object(stdClass)#4 (0) {
  }
}
bool(true)
bool(true)
array(2) {
  ["y"]=>
  object(stdClass)#2 (0) {
  }
  ["x"]=>
  NULL
}
object(MyAttribute)#11 (2) {
  ["x"]=>
  NULL
  ["y"]=>
  object(stdClass)#9 (0) {
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn attribute_to_string_args() {
    super::assert_php(
        r#"<?php
// ReflectionAttribute::__toString() lists the arguments from their constant
// expressions: a named argument keeps its name, and literals print folded
namespace N;

#[Attribute]
class A { public function __construct(...$a) {} }

class Foo { const BAR = 1; }

#[A(PHP_INT_MAX, 1 + 2, Foo::BAR, [1, PHP_INT_MAX], 'a' . 'b', true, null, 1.5, new Foo, new Foo(1), [1, 2][0], x: 9)]
function f() {}

echo (new \ReflectionFunction('N\f'))->getAttributes()[0];

// `new` in an argument is evaluated on demand, so it does not take an object
// handle until getArguments()/newInstance() asks for one
#[A(null, new Foo)]
class G {}

$ra = (new \ReflectionClass(G::class))->getAttributes()[0];
var_dump(new Foo);
var_dump($ra->getArguments()[1] instanceof Foo);
"#,
        r#"Attribute [ N\A ] {
  - Arguments [12] {
    Argument #0 [ N\PHP_INT_MAX ]
    Argument #1 [ 3 ]
    Argument #2 [ 1 ]
    Argument #3 [ [1, N\PHP_INT_MAX] ]
    Argument #4 [ 'ab' ]
    Argument #5 [ true ]
    Argument #6 [ NULL ]
    Argument #7 [ 1.5 ]
    Argument #8 [ new \N\Foo() ]
    Argument #9 [ new \N\Foo(1) ]
    Argument #10 [ 1 ]
    Argument #11 [ x = 9 ]
  }
}
object(N\Foo)#2 (0) {
}
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn basics() {
    super::assert_php(
        r#"<?php
// Reflection API basics
class Base {
    public const BK = 'base';
    protected $bp = 1;
}
class C extends Base {
    public function foo(int $x, string $s = "d"): string { return $s . $x; }
    private int $p = 5;
    public const K = 7;
    public static function sm($a, $b = 2, $c = 3) { return $a + $b + $c; }
}

$r = new ReflectionClass('C');
var_dump($r->getName(), $r->hasMethod('foo'), $r->hasMethod('nope'), $r->hasProperty('p'), $r->hasConstant('K'), $r->hasConstant('BK'), $r->hasConstant('MISSING'));
$m = $r->getMethod('foo');
var_dump($m->getName(), $m->isPublic(), $m->isPrivate(), $m->isProtected(), $m->getNumberOfParameters(), $m->getNumberOfRequiredParameters());
$p = $m->getParameters();
var_dump($p[0]->getName(), (string)$p[0]->getType(), $p[1]->getName(), $p[1]->isDefaultValueAvailable(), $p[1]->getDefaultValue());
var_dump((string)$m->getReturnType());
$obj = $r->newInstance();
var_dump($m->invoke($obj, 3));

$sm = $r->getMethod('sm');
var_dump($sm->invoke(null, 1), $sm->invoke(null, 1, 10));

$f = new ReflectionFunction('strlen');
var_dump($f->getName(), $f->getNumberOfParameters());

$consts = $r->getConstants();
var_dump($consts);

// exceptions propagate through reflection invoke/newInstance
function thrower3() { throw new Exception("boom"); }
try { (new ReflectionFunction("thrower3"))->invoke(); } catch (Exception $e) { echo "caught fn\n"; }
class T3 { function __construct() { throw new RuntimeException("ctor"); } }
try { (new ReflectionClass("T3"))->newInstance(); } catch (RuntimeException $e) { echo "caught ctor\n"; }

// user classes with a Reflection* name prefix are NOT internal
class ReflectionHelper { public $a = 1; }
var_dump(new ReflectionHelper());

// getConstants: child overrides win
class GA { const GX = 1; const GY = 2; }
class GB extends GA { const GX = 10; }
var_dump((new ReflectionClass('GB'))->getConstants());
// getValue reads real props
class GP { public int $x = 5; }
$rp = new ReflectionProperty("GP", "x");
var_dump($rp->getValue(new GP()));
// isStatic / isInstantiable
class GS {
    static function sm() {}
    private function __construct() {}
}
var_dump((new ReflectionMethod("GS", "sm"))->isStatic());
var_dump((new ReflectionClass("GS"))->isInstantiable());
var_dump((new ReflectionClass("GB"))->isInstantiable());
// getProperty on missing prop throws ReflectionException
try { (new ReflectionClass("GB"))->getProperty("nope"); } catch (ReflectionException $e) { echo "caught: ", $e->getMessage(), "\n"; }
// ReflectionClass accepts an object
var_dump((new ReflectionClass(new GP()))->getName());

// getAttributes: named args become string keys, positional stay ints
#[\Attr1, \Attr2(5, name: "x")]
class GA2 { }
$ga = (new ReflectionClass('GA2'))->getAttributes();
foreach ($ga as $a) { echo $a->getName(), " "; var_dump($a->getArguments()); }
// method attributes
$gm = (new ReflectionMethod('C', 'foo'))->getAttributes();
echo count($gm), "\n";

// ReflectionObject shares the ReflectionClass surface
class RO { public $x = 1; private $y = 2; function m() { return 3; } }
$ro = new RO();
$ro_r = new ReflectionObject($ro);
var_dump($ro_r->getName(), $ro_r->hasProperty("x"), $ro_r->getMethod("m")->invoke($ro), $ro_r->getProperty("x")->getValue($ro));
echo count($ro_r->getProperties()), "\n";
"#,
        r#"string(1) "C"
bool(true)
bool(false)
bool(true)
bool(true)
bool(true)
bool(false)
string(3) "foo"
bool(true)
bool(false)
bool(false)
int(2)
int(1)
string(1) "x"
string(3) "int"
string(1) "s"
bool(true)
string(1) "d"
string(6) "string"
string(2) "d3"
int(6)
int(14)
string(6) "strlen"
int(1)
array(2) {
  ["K"]=>
  int(7)
  ["BK"]=>
  string(4) "base"
}
caught fn
caught ctor
object(ReflectionHelper)#9 (1) {
  ["a"]=>
  int(1)
}
array(2) {
  ["GX"]=>
  int(10)
  ["GY"]=>
  int(2)
}
int(5)
bool(true)
bool(false)
bool(true)
caught: Property GB::$nope does not exist
string(2) "GP"
Attr1 array(0) {
}
Attr2 array(2) {
  [0]=>
  int(5)
  ["name"]=>
  string(1) "x"
}
0
string(2) "RO"
bool(true)
int(3)
int(1)
2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_const_undefined_message() {
    super::assert_php(
        r#"<?php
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
"#,
        b"Undefined constant self::UNKNOWN\nUndefined constant self::UNKNOWN\n",
        0,
    );
}

#[test]
fn class_constant() {
    super::assert_php(
        r#"<?php
// ReflectionClassConstant: getValue ignores visibility, hasType/getType,
// isDeprecated comes from #[\Deprecated] on the constant
class C {
    public const bool PUB = true;
    /** doc */
    protected const PROT = 4;
    private const PRIV = "keepOut";
    public final const FINAL = "foo";
    public const int TYPED = 7;
    #[\Deprecated]
    public const OLD = 1;
    #[\Deprecated(since: '8.4', message: 'use NEW')]
    public const OLDER = 2;
}
$o = new C;
foreach (['PUB', 'PROT', 'PRIV', 'FINAL', 'TYPED', 'OLD', 'OLDER'] as $n) {
    $r = new ReflectionClassConstant($o, $n);
    printf(
        "%s = %s mod=%d type=%s has=%d dep=%d\n",
        $n,
        var_export($r->getValue(), true),
        $r->getModifiers(),
        $r->getType() ?? 'NULL',
        $r->hasType(),
        $r->isDeprecated()
    );
}
echo new ReflectionClassConstant('C', 'PROT');
"#,
        r#"PUB = true mod=1 type=bool has=1 dep=0
PROT = 4 mod=2 type=NULL has=0 dep=0
PRIV = 'keepOut' mod=4 type=NULL has=0 dep=0
FINAL = 'foo' mod=33 type=NULL has=0 dep=0
TYPED = 7 mod=1 type=int has=1 dep=0
OLD = 1 mod=1 type=NULL has=0 dep=1
OLDER = 2 mod=1 type=NULL has=0 dep=1
/** doc */
Constant [ protected int PROT ] { 4 }
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_constant_declaring() {
    super::assert_php(
        r#"<?php
// ReflectionClassConstant reports the declaring class, not the reflected one
class Foo
{
    const FOO = 'foo';
}
class Bar extends Foo
{
}

$c = new ReflectionClassConstant(Bar::class, 'FOO');
var_dump($c->class);
var_dump($c->getDeclaringClass()->getName());
var_dump((string) $c);
foreach ((new ReflectionClass(Bar::class))->getReflectionConstants() as $k) {
    var_dump($k->class);
    var_dump((string) $k);
}

// hasProperty() sees a dynamic property of the reflected instance
class Base
{
    private mixed $shadow;
    private mixed $onlyBase;
}
#[AllowDynamicProperties]
class Child extends Base
{
}
$o = new Child();
$o->shadow = true;
$o->noShadow = true;
$r = new ReflectionObject($o);
var_dump($r->hasProperty('shadow'), $r->hasProperty('noShadow'), $r->hasProperty('onlyBase'));
var_dump($r->getProperty('shadow')->getDeclaringClass()->getName());

// newInstance marks a throwing constructor failed: no destructor
class Boom
{
    public function __construct()
    {
        throw new Exception('boom');
    }
    public function __destruct()
    {
        echo "__destruct\n";
    }
}
try {
    (new ReflectionClass('Boom'))->newInstance();
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"string(3) "Foo"
string(3) "Foo"
string(39) "Constant [ public string FOO ] { foo }
"
string(3) "Foo"
string(39) "Constant [ public string FOO ] { foo }
"
bool(true)
bool(true)
bool(false)
string(5) "Child"
boom
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn class_constants() {
    super::assert_php(
        r#"<?php
class X
{
    /** X1 doc */
    const X1 = 1;
    const X2 = 2;
    protected const XP = 'p';
    private const XR = 'r';
}
class Y extends X
{
    const Y1 = 10;
    /** Y2 doc */
    const Y2 = 20;
}

$r = new ReflectionClass('Y');
foreach ($r->getReflectionConstants() as $c) {
    echo $c->getName(), ' ', $c->getClass()->getName(), ' ', $c->getModifiers(), ' ';
    var_dump($c->getValue());
}
var_dump($r->hasConstant('X1'), $r->hasConstant('nope'));
$c = $r->getReflectionConstant('Y2');
var_dump($c->getName(), $c->isPublic(), $c->isPrivate());
$c = $r->getReflectionConstant('XP');
var_dump($c->isProtected(), $c->getModifiers());

// defined() honours visibility
var_dump(defined('X::XP'), defined('X::XR'), defined('X::X1'));
class Sub extends X
{
    function t()
    {
        var_dump(defined('X::XP'), defined('X::XR'));
    }
}
(new Sub)->t();
"#,
        b"Y1 \nFatal error: Uncaught Error: Call to undefined method ReflectionClassConstant::getClass() in /case.php:19\nStack trace:\n#0 {main}\n  thrown in /case.php on line 19\n",
        255,
    );
}

#[test]
fn cloneable() {
    super::assert_php(
        r#"<?php
// Reflection objects are uncloneable (no_clone), and isCloneable() says so
foreach (['ReflectionClass', 'ReflectionProperty', 'ReflectionMethod', 'ReflectionFunction',
          'ReflectionObject', 'ReflectionParameter', 'ReflectionNamedType', 'ReflectionExtension',
          'ReflectionAttribute', 'ReflectionEnum', 'ReflectionClassConstant', 'ReflectionConstant',
          'ReflectionUnionType', 'ReflectionIntersectionType', 'ReflectionEnumUnitCase'] as $c) {
    try {
        $o = (new ReflectionClass($c))->newInstanceWithoutConstructor();
        clone $o;
        echo "$c cloneable\n";
    } catch (Throwable $e) {
        echo "$c: ", $e->getMessage(), "\n";
    }
}
try {
    clone new ReflectionException('x');
} catch (Throwable $e) {
    echo "ReflectionException: ", $e->getMessage(), "\n";
}
foreach (['ReflectionClass', 'ReflectionException', 'stdClass'] as $c) {
    var_dump((new ReflectionClass($c))->isCloneable());
}
"#,
        r#"ReflectionClass: Trying to clone an uncloneable object of class ReflectionClass
ReflectionProperty: Trying to clone an uncloneable object of class ReflectionProperty
ReflectionMethod: Trying to clone an uncloneable object of class ReflectionMethod
ReflectionFunction: Trying to clone an uncloneable object of class ReflectionFunction
ReflectionObject: Trying to clone an uncloneable object of class ReflectionObject
ReflectionParameter: Trying to clone an uncloneable object of class ReflectionParameter
ReflectionNamedType: Trying to clone an uncloneable object of class ReflectionNamedType
ReflectionExtension: Trying to clone an uncloneable object of class ReflectionExtension
ReflectionAttribute: Trying to clone an uncloneable object of class ReflectionAttribute
ReflectionEnum: Trying to clone an uncloneable object of class ReflectionEnum
ReflectionClassConstant: Trying to clone an uncloneable object of class ReflectionClassConstant
ReflectionConstant: Trying to clone an uncloneable object of class ReflectionConstant
ReflectionUnionType: Trying to clone an uncloneable object of class ReflectionUnionType
ReflectionIntersectionType: Trying to clone an uncloneable object of class ReflectionIntersectionType
ReflectionEnumUnitCase: Trying to clone an uncloneable object of class ReflectionEnumUnitCase
ReflectionException: Trying to clone an uncloneable object of class ReflectionException
bool(false)
bool(false)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn closure_and_params() {
    super::assert_php(
        r#"<?php
// scoped closures are public; a function without parameters omits the
// `- Parameters` block; dynamic properties print as `<dynamic>`
class C {
    public function make(): Closure {
        return function () {};
    }
}
$r = new ReflectionFunction((new C)->make());
echo $r;
echo new ReflectionFunction('strlen'), "\n";
var_dump($r->getClosureScopeClass()->getName());
$o = (object) ["dyn" => 1];
$p = new ReflectionProperty($o, "dyn");
echo $p;
class D { public $real; }
echo new ReflectionProperty('D', 'real');
"#,
        r#"Closure [ <user> public method {closure:C::make():6} ] {
  @@ /case.php 6 - 6
}
Function [ <internal:Core> function strlen ] {

  - Parameters [1] {
    Parameter #0 [ <required> string $string ]
  }
  - Return [ int ]
}

string(1) "C"
Property [ <dynamic> public $dyn ]
Property [ public $real = NULL ]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_and_reserved_classes() {
    super::assert_php(
        r#"<?php
// ReflectionClass does not keep the instance, so `getMethod('__invoke')` on a
// Closure reflects a fresh, empty closure; reserved internal classes report
// PHP's message.
$c1 = function ($v) { return $v; };
$c2 = function ($v) { return $v; };
$m = (new ReflectionClass($c1))->getMethod('__invoke');
echo $m, "\n";
var_dump($m->getNumberOfParameters());
$m = new ReflectionMethod($c1, '__invoke');
var_dump($m->getNumberOfParameters(), $m->invokeArgs($c1, ['hello']), $m->invokeArgs($c2, ['world']));
foreach (['Closure', 'Generator'] as $cls) {
    try {
        new $cls;
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    (new ReflectionClass('Generator'))->newInstanceWithoutConstructor();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"Method [ <internal> public method __invoke ] {
}

int(0)
int(1)
string(5) "hello"
string(5) "world"
Instantiation of class Closure is not allowed
The "Generator" class is reserved for internal use and cannot be manually instantiated
Class Generator is an internal class marked as final that cannot be instantiated without invoking its constructor
"#.as_bytes(),
        0,
    );
}

#[test]
fn closure_getmethod_handle() {
    super::assert_php(
        r#"<?php
// ReflectionClass::getMethod('__invoke') on the bare Closure class builds a
// throwaway Closure first, so the ReflectionMethod takes the next handle
$closure = function ($a) { echo $a; };

$r = new ReflectionClass('closure');
var_dump($r->getMethod('__invoke')->getName());
var_dump($r->getMethod('__invoke')->getDeclaringClass()->getName());

$r = new ReflectionClass($closure);
var_dump($r->getMethod('__invoke')->getName());
var_dump($r->getMethod('__invoke')->getNumberOfParameters());

$r = new ReflectionObject($closure);
var_dump($r->getMethod('__invoke')->getName());
"#,
        b"string(8) \"__invoke\"\nstring(7) \"Closure\"\nstring(8) \"__invoke\"\nint(0)\nstring(8) \"__invoke\"\n",
        0,
    );
}

#[test]
fn closure_invoke_in_get_methods() {
    super::assert_php(
        r#"<?php
// ReflectionClass::getMethods() on Closure lists the synthetic `__invoke`
// (php_reflection.c:4678), for the bare class and for a closure instance.
$rc = new ReflectionClass(Closure::class);
foreach ($rc->getMethods() as $m) {
    echo $m->name, "\n";
}
echo (string) $rc->getMethod('__invoke');
$m = $rc->getMethod('__invoke');
$m->invoke(function ($w) {
    echo "Hello $w!\n";
}, "World");

$c = function ($w) {
    echo "Again $w\n";
};
foreach ((new ReflectionClass($c))->getMethods(ReflectionMethod::IS_PUBLIC) as $m) {
    if ($m->name == '__invoke') {
        $m->invoke($c, "there");
    }
}
var_dump($rc->hasMethod('__invoke'));
"#,
        r#"__construct
bind
bindTo
call
fromCallable
getCurrent
__invoke
Method [ <internal> public method __invoke ] {
}
Hello World!
Again there
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_invoke_method() {
    super::assert_php(
        r#"<?php
// A closure object answers `__invoke` from its own body (the class table has
// no such method); the reflected internal trampoline reports no parameters
// unless the closure body is a user function.
$c = function (int $x) { return $x * 2; };
var_dump($c->__invoke(3));
var_dump(method_exists($c, '__invoke'));
$m = new ReflectionMethod($c, '__invoke');
echo $m, "\n";
try {
    new ReflectionMethod('Closure', '__invoke');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
$f = function () {};
$r = new ReflectionMethod($f, '__invoke');
unset($f);
echo $r, "\n";
"#,
        r#"int(6)
bool(true)
Method [ <internal> public method __invoke ] {

  - Parameters [1] {
    Parameter #0 [ <required> int $x ]
  }
}

Method Closure::__invoke() does not exist
Method [ <internal> public method __invoke ] {
}

"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_invoke_this() {
    super::assert_php(
        r#"<?php
// A Closure object's body is a copy with CLOSURE set (plus FAKE_CLOSURE for
// first-class callables), and ReflectionFunction::invoke runs it with the
// bound $this rather than the Closure object
class Alpha {
    public $message = "Valid representation";
    public function bravo() {
        return $this->message;
    }
}

$a = new Alpha();
$m = new ReflectionMethod($a, 'bravo');
$cl = $m->getClosure($a);
$rc = new ReflectionFunction($cl);
var_dump($rc->isClosure(), $rc->isAnonymous());
var_dump($rc->getClosureThis()->message);
var_dump($rc->invoke());

$fn = strlen(...);
$rf = new ReflectionFunction($fn);
var_dump($rf->isClosure(), $rf->isAnonymous());
echo $rf, "\n";

function named() {}
$rn = new ReflectionFunction(named(...));
var_dump($rn->isClosure(), $rn->isAnonymous());
echo $rn, "\n";

// a plain method is not a closure
var_dump((new ReflectionMethod('Alpha', 'bravo'))->isClosure());
"#,
        r#"bool(true)
bool(false)
string(20) "Valid representation"
string(20) "Valid representation"
bool(true)
bool(false)
Closure [ <internal:Core> function strlen ] {

  - Parameters [1] {
    Parameter #0 [ <required> string $string ]
  }
  - Return [ int ]
}

bool(true)
bool(false)
Closure [ <user> function named ] {
  @@ /case.php 25 - 25
}

bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn closure_used_variables() {
    super::assert_php(
        r#"<?php
// getClosureUsedVariables reports only use()/arrow-fn captures (not static
// declarations), keeps by-ref captures as references, and skips undefined ones
$f = function () {
    static $one = 1;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$one = 1;
$two = 2;
$f = function () use ($one, $two) {
    static $three = 3;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$f = fn () => $three = [$one];
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

$f = function () use (&$one) {
    static $three = 3;
};
var_dump((new ReflectionFunction($f))->getClosureUsedVariables());

var_dump((new ReflectionFunction('strlen'))->getClosureUsedVariables());
"#,
        r#"array(0) {
}
array(2) {
  ["one"]=>
  int(1)
  ["two"]=>
  int(2)
}
array(1) {
  ["one"]=>
  int(1)
}
array(1) {
  ["one"]=>
  &int(1)
}
array(0) {
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn constant_table_order() {
    super::assert_php(
        r#"<?php
// CE_CONSTANTS_TABLE order: a user class lists its own constants first and
// inherits afterwards, while an internal class declares its constants after
// do_inheritance, so inherited names keep the earlier slot.
class P { const PC = 1; private const PP = 9; }
interface I { const IC = 2; }
class C extends P implements I { const CC = 3; }
echo implode(',', array_keys((new ReflectionClass('C'))->getConstants())), "\n";

// an override re-takes the declaration's slot
class C2 extends P { const CC = 3; const PC = 4; }
echo implode(',', array_keys((new ReflectionClass('C2'))->getConstants())), "\n";

echo implode(',', array_keys((new ReflectionClass('ArrayIterator'))->getConstants())), "\n";
echo implode(',', array_keys((new ReflectionClass('RecursiveArrayIterator'))->getConstants())), "\n";
class R extends RecursiveArrayIterator { const X = 5; }
echo implode(',', array_keys((new ReflectionClass('R'))->getConstants())), "\n";

var_dump((new ReflectionClass('C2'))->getConstants());
var_dump((new ReflectionClass('C2'))->getConstant('PP'));
"#,
        r#"CC,PC,IC
CC,PC
STD_PROP_LIST,ARRAY_AS_PROPS
STD_PROP_LIST,ARRAY_AS_PROPS,CHILD_ARRAYS_ONLY
X,STD_PROP_LIST,ARRAY_AS_PROPS,CHILD_ARRAYS_ONLY
array(2) {
  ["CC"]=>
  int(3)
  ["PC"]=>
  int(4)
}

Deprecated: ReflectionClass::getConstant() for a non-existent constant is deprecated, use ReflectionClass::hasConstant() to check if the constant exists in /case.php on line 20
bool(false)
"#.as_bytes(),
        0,
    );
}

#[test]
fn constant_to_string() {
    super::assert_php(
        r#"<?php
// ReflectionConstant / ReflectionClassConstant value rendering: engine
// constants are persistent, and doubles use `zero_frac=false`.
define('MY_USER_CONST', 42);
class Demo
{
    public const A = 2.0;
    public const B = 1.5;
    public const C = 1e20;
    public const D = NAN;
    public const E = [1, 2];
}
echo new ReflectionConstant('MY_USER_CONST');
echo new ReflectionConstant('NAN');
echo new ReflectionConstant('PHP_EOL');
echo new ReflectionConstant('E_ERROR');
echo new ReflectionClassConstant(Demo::class, 'A');
echo new ReflectionClassConstant(Demo::class, 'B');
echo new ReflectionClassConstant(Demo::class, 'C');
echo new ReflectionClassConstant(Demo::class, 'D');
echo new ReflectionClassConstant(Demo::class, 'E');
"#,
        b"Constant [ int MY_USER_CONST ] { 42 }\nConstant [ <persistent> float NAN ] { NAN }\nConstant [ <persistent> string PHP_EOL ] { \n }\nConstant [ <persistent> int E_ERROR ] { 1 }\nConstant [ public float A ] { 2 }\nConstant [ public float B ] { 1.5 }\nConstant [ public float C ] { 1.0E+20 }\nConstant [ public float D ] { NAN }\nConstant [ public array E ] { Array }\n",
        0,
    );
}

#[test]
fn declared_materialized() {
    super::assert_php(
        super::shared::REFLECTION_DECLARED_MATERIALIZED,
        r#"bool(true)
bool(true)
array(1) {
  [0]=>
  string(15) "aliasofinternal"
}
array(1) {
  [0]=>
  string(15) "aliasofiterator"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn default_value_format() {
    super::assert_php(
        super::shared::REFLECTION_DEFAULT_VALUE_FORMAT,
        r#"Function [ <user> function foo ] {
  @@ /case.php 7 - 9

  - Parameters [9] {
    Parameter #0 [ <optional> $x = ['a', 'b'] ]
    Parameter #1 [ <optional> $y = ['x' => 'y'] ]
    Parameter #2 [ <optional> $z = [0 => 0, 2 => -2] ]
    Parameter #3 [ <optional> $a = [[], [1], [2, 3]] ]
    Parameter #4 [ <optional> $s = ['it's', 'a\\b', 'tab\there'] ]
    Parameter #5 [ <optional> $e = Suit::Hearts ]
    Parameter #6 [ <optional> $n = NULL ]
    Parameter #7 [ <optional> $b = false ]
    Parameter #8 [ <optional> $d = 1.5 ]
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dnf_types() {
    super::assert_php(
        r#"<?php
// DNF types: `getTypes()` keeps each `(A&B)` part of a union whole, while an
// intersection type lists plain named types.
interface A {}
interface B {}
interface C {}
function pure(A&B $x): void {}
function dnf(D&C $x): void {}
function nullableDnf((A&B)|null $x): void {}
function mixedDnf((A&B)|C $x): void {}
foreach (['pure', 'dnf', 'nullableDnf', 'mixedDnf'] as $f) {
    $t = (new ReflectionFunction($f))->getParameters()[0]->getType();
    echo $f, ": ", get_class($t), " ", $t, "\n";
    foreach ($t->getTypes() as $p) {
        echo "  ", get_class($p), " ", $p, "\n";
        if ($p instanceof ReflectionUnionType || $p instanceof ReflectionIntersectionType) {
            foreach ($p->getTypes() as $q) {
                echo "    ", get_class($q), " ", $q, "\n";
            }
        }
    }
}
"#,
        r#"pure: ReflectionIntersectionType A&B
  ReflectionNamedType A
  ReflectionNamedType B
dnf: ReflectionIntersectionType D&C
  ReflectionNamedType D
  ReflectionNamedType C
nullableDnf: ReflectionUnionType (A&B)|null
  ReflectionIntersectionType A&B
    ReflectionNamedType A
    ReflectionNamedType B
  ReflectionNamedType null
mixedDnf: ReflectionUnionType (A&B)|C
  ReflectionIntersectionType A&B
    ReflectionNamedType A
    ReflectionNamedType B
  ReflectionNamedType C
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn doc_comment_closure() {
    super::assert_php(
        r#"<?php
// A closure takes the pending doc comment at its own backup_doc_comment slot,
// so a body comment does not shadow the enclosing one, and a comment inside
// an attribute group belongs to the closure there, not to the declaration.
/** outer */
$f = function () {
    /** body */
};
var_dump((new ReflectionFunction($f))->getDocComment());

/** arrow */
$g = fn() => 1;
var_dump((new ReflectionFunction($g))->getDocComment());

/** after */
function h() {}
var_dump((new ReflectionFunction('h'))->getDocComment());

/** class doc */
#[Attr(
    /** closure arg */
    static function () {},
)]
class C {}
var_dump((new ReflectionClass('C'))->getDocComment());
$a = (new ReflectionClass('C'))->getAttributes()[0]->getArguments();
var_dump((new ReflectionFunction($a[0]))->getDocComment());

/** promoted */
class P
{
    public function __construct(
        /** promoted doc */
        public int $x = 1,
    ) {
    }
}
var_dump((new ReflectionProperty('P', 'x'))->getDocComment());
echo new ReflectionClass('P');
"#,
        r#"string(12) "/** outer */"
string(12) "/** arrow */"
string(12) "/** after */"
string(16) "/** class doc */"
string(18) "/** closure arg */"
string(19) "/** promoted doc */"
/** promoted */
Class [ <user> class P ] {
  @@ /case.php 30-37

  - Constants [0] {
  }

  - Static properties [0] {
  }

  - Static methods [0] {
  }

  - Properties [1] {
    /** promoted doc */
    Property [ public int $x ]
  }

  - Methods [1] {
    Method [ <user, ctor> public method __construct ] {
      @@ /case.php 32 - 36

      - Parameters [1] {
        Parameter #0 [ <optional> int $x = 1 ]
      }
    }
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn doc_comment_scopes() {
    super::assert_php(
        r#"<?php
/** outer class */
#[A([1, [2, 3]], /** ignored within attribute */ 4)]
class IndexedDocs {
    /** first */ public $first, $second;
    /** method */ #[A([1, 2])] public function f() {}
    /** constant */ const FIRST = 1, SECOND = 2;
}
$r = new ReflectionClass(IndexedDocs::class);
var_dump($r->getDocComment());
foreach ($r->getProperties() as $p) var_dump($p->getName(), $p->getDocComment());
foreach ($r->getMethods() as $m) var_dump($m->getName(), $m->getDocComment());
foreach ($r->getReflectionConstants() as $c) var_dump($c->getName(), $c->getDocComment());
/** carried */ $unrelated = 1;
function carried_doc() {}
var_dump((new ReflectionFunction('carried_doc'))->getDocComment());
/** consumed */ const CONSUME_DOC = 1;
function no_doc() {}
var_dump((new ReflectionFunction('no_doc'))->getDocComment());
"#,
        r#"string(18) "/** outer class */"
string(5) "first"
string(12) "/** first */"
string(6) "second"
bool(false)
string(1) "f"
string(13) "/** method */"
string(5) "FIRST"
string(15) "/** constant */"
string(6) "SECOND"
bool(false)
string(14) "/** carried */"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn doc_comments() {
    super::assert_php(
        r#"<?php
/** Class doc */
class A
{
    /** const doc */
    const X = 1;
    const Y = 2;
    /** prop doc */
    public $p = 1;
    /** method doc */
    function m()
    {
    }
    #[Deprecated]
    /** after an attribute */
    function n()
    {
    }
}
/** fn doc */
function f()
{
}

$r = new ReflectionClass('A');
var_dump($r->getDocComment());
foreach ($r->getReflectionConstants() as $c) {
    echo $c->getName(), ' => ';
    var_dump($c->getDocComment());
}
foreach ($r->getProperties() as $p) {
    echo $p->getName(), ' => ';
    var_dump($p->getDocComment());
}
var_dump((new ReflectionMethod('A', 'm'))->getDocComment());
var_dump((new ReflectionMethod('A', 'n'))->getDocComment());
var_dump((new ReflectionFunction('f'))->getDocComment());
var_dump((new ReflectionFunction('strlen'))->getDocComment());

// a doc comment does not attach across a real statement
/** not attached */
$x = 1;
function g()
{
}
var_dump((new ReflectionFunction('g'))->getDocComment());

// the scanner slot survives ordinary statements but not `}` or a list element
class P
{
    /** list doc */
    public $a, $b;
    public $c;
}
$r = new ReflectionClass('P');
foreach ($r->getProperties() as $p) {
    echo $p->getName(), ' => ';
    var_dump($p->getDocComment());
}
"#,
        r#"string(16) "/** Class doc */"
X => string(16) "/** const doc */"
Y => bool(false)
p => string(15) "/** prop doc */"
string(17) "/** method doc */"
string(25) "/** after an attribute */"
string(13) "/** fn doc */"
bool(false)
string(19) "/** not attached */"
a => string(15) "/** list doc */"
b => bool(false)
c => bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dynamic_property_and_default_scope() {
    super::assert_php(
        r#"<?php
// A dynamic property has no property_info: `prop_get_flags` reports PUBLIC and
// `getValue` reads it by name from the reflected instance. A parameter default
// naming a constant resolves in the declaring function's class scope.
$o = new stdClass;
$o->prop = 'v';
$p = (new ReflectionObject($o))->getProperties()[0];
var_dump($p->isPublic(), $p->isStatic(), $p->isPrivate(), $p->isProtected());
var_dump($p->isDefault(), $p->getModifiers());
var_dump($p->getValue($o));
class Baz {
    const B = 3;
}
class Foo {
    const X = 1;
    public function x($a = self::X, $b = Baz::B) {}
}
foreach ((new ReflectionMethod('Foo', 'x'))->getParameters() as $q) {
    echo $q->getName(), '=', $q->getDefaultValue(), ' ', $q->getDefaultValueConstantName(), "\n";
}
"#,
        r#"bool(true)
bool(false)
bool(false)
bool(false)
bool(false)
int(1)
string(1) "v"
a=1 self::X
b=3 Baz::B
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn dynamic_property_set_value() {
    super::assert_php(
        r#"<?php
$original = (object) ['child' => new stdClass];
$copy = clone $original;
$property = (new ReflectionObject($original))->getProperty('child');
$property->setValue($copy, clone $property->getValue($copy));
var_dump($copy->child !== $original->child, $copy == $original);
"#,
        b"bool(true)\nbool(true)\n",
        0,
    );
}

#[test]
fn enum_case_objects() {
    super::assert_php(
        r#"<?php
// ReflectionEnum*: case doc comments, the "is a case" / "is not a backed
// case" constructor checks, and getValue returning the case object
enum Foo {
    /** Example doc comment */
    case Bar;
    const Baz = self::Bar;
    case Qux;
}
enum IntEnum: int {
    case One = 1;
}
var_dump((new ReflectionClassConstant('Foo', 'Bar'))->getDocComment());
var_dump((new ReflectionEnumUnitCase('Foo', 'Qux'))->getDocComment());
var_dump((new ReflectionClassConstant('Foo', 'Baz'))->getDocComment());
var_dump((new ReflectionEnumUnitCase('Foo', 'Bar'))->getValue());
var_dump((new ReflectionEnumBackedCase('IntEnum', 'One'))->getBackingValue());
foreach ([['Foo', 'Baz'], ['Foo', 'Nope'], ['IntEnum', 'One']] as [$c, $k]) {
    try {
        new ReflectionEnumUnitCase($c, $k);
        echo "$c::$k ok\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    new ReflectionEnumBackedCase('Foo', 'Bar');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"string(26) "/** Example doc comment */"
bool(false)
bool(false)
enum(Foo::Bar)
int(1)
Constant Foo::Baz is not a case
Constant Foo::Nope does not exist
IntEnum::One ok
Enum case Foo::Bar is not a backed case
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn enum_reflection() {
    super::assert_php(
        r#"<?php
// ReflectionEnum: `Class "X" is not an enum`, getCase distinguishes a missing
// constant from a non-case, getCases appends (does not key by case name)
enum E {
    case A;
    const B = self::A;
}
enum B: int {
    case A = 1;
    const B = self::A;
}
foreach ([['E', 'A'], ['E', 'B'], ['E', 'Z'], ['B', 'A'], ['B', 'B']] as [$c, $k]) {
    try {
        $r = (new ReflectionEnum($c))->getCase($k);
        echo get_class($r), ' ', $r->name, "\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
foreach (['E', 'B'] as $c) {
    echo implode(',', array_map(fn($x) => $x->name, (new ReflectionEnum($c))->getCases())), "\n";
    echo json_encode(array_keys((new ReflectionEnum($c))->getCases())), "\n";
}
try {
    new ReflectionEnum('stdClass');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"ReflectionEnumUnitCase A
E::B is not a case
Case E::Z does not exist
ReflectionEnumBackedCase A
B::B is not a case
A
[0]
A
[0]
Class "stdClass" is not an enum
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn eval_line() {
    super::assert_php(
        r#"<?php
// A heredoc's AST line is where its body starts, so `eval(<<<E ... E)` reports
// the body line, not the `eval(` line (`ast_create_zval_with_lineno`).
eval(<<<'A'
class A {
}
A
);
eval(<<<'B'

class B {}
B
);
eval("class C {}
");
echo (new ReflectionClass('A'))->getFileName(), "\n";
echo (new ReflectionClass('B'))->getFileName(), "\n";
echo (new ReflectionClass('C'))->getFileName(), "\n";
"#,
        b"/case.php(5) : eval()'d code\n/case.php(10) : eval()'d code\n/case.php(14) : eval()'d code\n",
        0,
    );
}

#[test]
fn exception_handler_trace() {
    super::assert_php(
        r#"<?php
// set_exception_handler runs from a fresh top-level frame: the trace of an
// exception created inside it has no caller file/line ([internal function])
set_exception_handler(function ($e) {
    $inner = new Exception();
    echo $inner->getTraceAsString(), "\n";
});
throw new Exception("x");
"#,
        b"#0 [internal function]: {closure:/case.php:4}(Object(Exception))\n#1 {main}\n",
        0,
    );
}

#[test]
fn function_is_anonymous() {
    super::assert_php(
        r#"<?php
// ReflectionFunction::isAnonymous / isDisabled, and getFunction() after the
// generator terminated.
$rf = new ReflectionFunction(function () {});
var_dump($rf->isAnonymous());
$rf = new ReflectionFunction('strlen');
var_dump($rf->isAnonymous());
$rf = new ReflectionFunction(strlen(...));
var_dump($rf->isAnonymous());

function gen()
{
    yield 1;
}
$g = gen();
$ref = new ReflectionGenerator($g);
echo "before: ", $ref->getFunction()->getName(), "\n";
foreach ($g as $v) {
}
echo "after: ", $ref->getFunction()->getName(), "\n";
"#,
        b"bool(true)\nbool(false)\nbool(false)\nbefore: gen\nafter: gen\n",
        0,
    );
}

#[test]
fn generator_fiber_reflection() {
    super::assert_named_php(
        "/generator_fiber_reflection.php",
        r#"<?php
// ReflectionGenerator / ReflectionFiber stack accessors.
function foo()
{
    yield 1;
    yield 2;
}
function bar()
{
    yield from foo();
}
$gen = bar();
$gen->valid();
$ref = new ReflectionGenerator($gen);
echo "line: ", $ref->getExecutingLine(), "\n";
echo "file: ", basename($ref->getExecutingFile()), "\n";
var_dump($ref->getExecutingGenerator() === $gen);
foreach ($ref->getTrace() as $f) {
    echo $f['function'], " @ ", $f['line'] ?? '-', "\n";
}

function empty_gen()
{
    return;
    yield;
}
$e = empty_gen();
$re = new ReflectionGenerator($e);
var_dump($re->isClosed());
$e->valid();
var_dump($re->isClosed());
try {
    $re->getExecutingLine();
} catch (ReflectionException $ex) {
    echo $ex->getMessage(), "\n";
}

$fiber = new Fiber(function () {
    Fiber::suspend(1);
});
$rf = new ReflectionFiber($fiber);
foreach (['getTrace', 'getExecutingFile', 'getExecutingLine'] as $m) {
    try {
        $rf->$m();
    } catch (Error $ex) {
        echo $ex->getMessage(), "\n";
    }
}
$fiber->start();
echo "fiber line: ", $rf->getExecutingLine(), "\n";
echo "fiber file: ", basename($rf->getExecutingFile()), "\n";
echo "callable: ", get_debug_type($rf->getCallable()), "\n";
$fiber->resume();
try {
    $rf->getCallable();
} catch (Error $ex) {
    echo $ex->getMessage(), "\n";
}
"#,
        r#"line: 10
file: generator_fiber_reflection.php
bool(false)
foo @ 10
bar @ -
bool(false)
bool(true)
Cannot fetch information from a closed Generator
Cannot fetch information from a fiber that has not been started or is terminated
Cannot fetch information from a fiber that has not been started or is terminated
Cannot fetch information from a fiber that has not been started or is terminated
fiber line: 39
fiber file: generator_fiber_reflection.php
callable: Closure
Cannot fetch the callable from a fiber that has terminated
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generator_yield_from_line() {
    super::assert_php(
        r#"<?php
// A generator suspended inside `yield from` reports the YIELD_FROM line, which
// PHP emits with the line the operand's compilation ends on
function outer() {
    yield 0;
    yield from (function () {
        yield 1;
        yield 2;
    })();
}
$o = outer();
$o->next();
$o->next();
var_dump((new ReflectionGenerator($o))->getExecutingLine());

function inner() {
    yield 1;
    yield 2;
}
function outer2() {
    yield 0;
    yield from inner();
}
$p = outer2();
$p->next();
$p->next();
var_dump((new ReflectionGenerator($p))->getExecutingLine());
var_dump((new ReflectionGenerator($p))->getExecutingGenerator() === $p);
var_dump(count((new ReflectionGenerator($p))->getTrace()));
"#,
        b"int(9)\nint(22)\nbool(false)\nint(2)\n",
        0,
    );
}

#[test]
fn get_extension() {
    super::assert_php(
        r#"<?php
// ReflectionClass::getExtension / ReflectionFunctionAbstract::getExtension:
// only internal entities with a module yield a ReflectionExtension, user
// entities and internal entities outside any module return NULL.
$e = (new ReflectionClass('stdClass'))->getExtension();
var_dump(get_class($e), $e->getName());
var_dump(get_class((new ReflectionFunction('sort'))->getExtension()));
var_dump((new ReflectionMethod('ReflectionClass', 'getName'))->getExtension()->getName());
class UserC
{
    function f() {}
}
function userFn() {}
var_dump((new ReflectionClass('UserC'))->getExtension());
var_dump((new ReflectionFunction('userFn'))->getExtension());
var_dump((new ReflectionMethod('UserC', 'f'))->getExtension());
"#,
        r#"string(19) "ReflectionExtension"
string(4) "Core"
string(19) "ReflectionExtension"
string(10) "Reflection"
NULL
NULL
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn inline_callable_doc_comment() {
    super::assert_php(
        r#"<?php
/** overwritten */
$closure = function /** closure return */ () { return []; };
$arrow = fn /** arrow return */ () => [];
/** before the keyword */
$previous = fn () => [];
$following = fn () => [];

foreach ([$closure, $arrow, $previous, $following] as $fn) {
    var_dump((new ReflectionFunction($fn))->getDocComment());
}
"#,
        r#"string(21) "/** closure return */"
string(19) "/** arrow return */"
string(25) "/** before the keyword */"
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn interface_order() {
    super::assert_php(
        super::shared::REFLECTION_INTERFACE_ORDER,
        r#"A: P1, P2, T, S1, S2
B: S1, S2, T
C: S1, P2, T, S2
D: Q, T, S2, S1
Q: S1, S2, T
E: UnitEnum, BackedEnum
Class [ <user> class A implements P1, P2, T, S1, S2 ] {
  @@ /case.php 9-9

  - Constants [0] {
  }

  - Static properties [0] {
  }

  - Static methods [0] {
  }

  - Properties [0] {
  }

  - Methods [0] {
  }
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn invoke_args_by_ref() {
    super::assert_php(
        r#"<?php
// invokeArgs()/invoke() hand the array to call_function, which copies
// each element as-is: a reference stays a reference (no by-ref warning)
$bar = new DateTime();
$args = [1, &$bar];

$function = function (int &$foo, DateTimeInterface &$bar) {};
(new ReflectionFunction($function))->invokeArgs($args);

$closure = function (int &$foo, DateTimeInterface &$bar) {};
(new ReflectionMethod($closure, '__invoke'))->invokeArgs($closure, $args);

function two_refs(int &$a, int &$b) {
    $a++;
    $b += 10;
}
$one = 1;
$two = 2;
(new ReflectionFunction('two_refs'))->invokeArgs([&$one, &$two]);
var_dump($one, $two);
"#,
        r#"
Warning: {closure:/case.php:7}(): Argument #1 ($foo) must be passed by reference, value given in /case.php on line 8

Warning: Closure::__invoke(): Argument #1 ($foo) must be passed by reference, value given in /case.php on line 11
int(2)
int(12)
"#.as_bytes(),
        0,
    );
}

#[test]
fn magic_closure_attributes() {
    super::assert_php(
        r#"<?php
// get_call_trampoline_func copies __call/__callStatic's attributes and
// deprecated flag onto the closure a magic callable creates
class Clazz {
    #[\Deprecated]
    function __call(string $name, array $params) {
    }

    #[\Deprecated("due to some reason")]
    static function __callStatic(string $name, array $params) {
    }
}

$foo = new Clazz;
foreach ([Closure::fromCallable([$foo, 'test']), $foo->test(...),
          Closure::fromCallable('Clazz::test'), Clazz::test(...)] as $closure) {
    $rc = new ReflectionFunction($closure);
    var_dump($rc->getAttributes()[0]->newInstance());
    var_dump($rc->isDeprecated());
}
"#,
        r#"object(Deprecated)#8 (2) {
  ["message"]=>
  NULL
  ["since"]=>
  NULL
}
bool(true)
object(Deprecated)#7 (2) {
  ["message"]=>
  NULL
  ["since"]=>
  NULL
}
bool(true)
object(Deprecated)#6 (2) {
  ["message"]=>
  string(18) "due to some reason"
  ["since"]=>
  NULL
}
bool(true)
object(Deprecated)#8 (2) {
  ["message"]=>
  string(18) "due to some reason"
  ["since"]=>
  NULL
}
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_constructor_temp_object() {
    super::assert_php(
        r#"<?php
// ReflectionMethod's object argument is a borrowing temporary: the variable
// holding its handle is released before the method lookup, so a temporary
// whose only holder is the argument is destroyed right there. Its destructor
// runs, and a throwing one surfaces before "ok".
class Quiet {
    function foo() {}
    function __destruct() { echo "dtor\n"; }
}
new ReflectionMethod(new Quiet(), "foo");
echo "ok\n";

class Bomb {
    function foo() {}
    function __destruct() { throw new Exception("bomb!"); }
}
try {
    new ReflectionMethod(new Bomb(), "foo");
} catch (Throwable $e) {
    echo $e->getMessage(), "\n";
}
echo "still ok\n";

// a variable argument keeps its handle, so nothing is destroyed here
$held = new Quiet();
$x = new ReflectionMethod($held, "foo");
echo "held\n";
"#,
        b"dtor\nok\nbomb!\nstill ok\nheld\ndtor\n",
        0,
    );
}

#[test]
fn method_invoke() {
    super::assert_php(
        r#"<?php
// ReflectionMethod::invoke/invokeArgs: the args array is argument #2, the
// object is #1, and a private/static method is callable through reflection
class T {
    private static function priv() { return 'priv'; }
    public function foo($a = 1) { return "foo($a)"; }
    public static function stat() { return 'stat'; }
}
$t = new T();
$m = new ReflectionMethod($t, 'foo');
var_dump($m->invokeArgs($t, [5]));
var_dump($m->invoke($t, 7));
var_dump(ReflectionMethod::createFromMethodName('T::priv')->invoke(null));
var_dump(ReflectionMethod::createFromMethodName('T::stat')->invokeArgs(null, []));
try {
    $m->invokeArgs(new stdClass(), []);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"string(6) "foo(5)"
string(6) "foo(7)"
string(4) "priv"
string(4) "stat"
Given object is not an instance of the class this method was declared in
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn method_invoke_args() {
    super::assert_php(
        r#"<?php
// createFromMethodName instantiates the called class; invoke()/invokeArgs()
// run their own argument parsing, so the abstract check comes first
class C {
    public function a() {
        echo "a()\n";
    }
    private static function priv() {
        echo "priv()\n";
    }
}

abstract class AbstractClass {
    abstract public function foo();
}

class MyReflectionMethod extends ReflectionMethod {}

$m = MyReflectionMethod::createFromMethodName('C::a');
var_dump($m instanceof MyReflectionMethod);
echo $m->getDeclaringClass()->getName(), "\n";

abstract class R extends ReflectionMethod {}
try {
    R::createFromMethodName('C::a');
} catch (Throwable $e) {
    echo $e::class, ": ", $e->getMessage(), "\n";
}

$c = new C;
$m = new ReflectionMethod('C', 'a');
$cases = [
    'invokeArgs none' => fn () => $m->invokeArgs(),
    'invokeArgs bool' => fn () => $m->invokeArgs(true),
    'invokeArgs 3' => fn () => $m->invokeArgs($c, [], 3),
    'invokeArgs int2' => fn () => $m->invokeArgs($c, 5),
    'invokeArgs ok' => fn () => $m->invokeArgs($c, []),
    'invoke none' => fn () => $m->invoke(),
    'invoke bool' => fn () => $m->invoke(true),
    'invoke ok' => fn () => $m->invoke($c),
    'invoke null' => fn () => $m->invoke(null),
];
foreach ($cases as $n => $fn) {
    try {
        $fn();
        echo "$n => ok\n";
    } catch (Throwable $e) {
        echo "$n => ", get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$priv = ReflectionMethod::createFromMethodName('C::priv');
var_dump($priv->invoke(null));

$abstract = ReflectionMethod::createFromMethodName('AbstractClass::foo');
foreach ([['invoke', [true]], ['invokeArgs', [$c]], ['invokeArgs', [true]]] as [$meth, $a]) {
    try {
        $abstract->$meth(...$a);
    } catch (ReflectionException $e) {
        var_dump($e->getMessage());
    }
}
"#,
        r#"bool(true)
C
Error: Cannot instantiate abstract class R
invokeArgs none => ArgumentCountError: ReflectionMethod::invokeArgs() expects exactly 2 arguments, 0 given
invokeArgs bool => ArgumentCountError: ReflectionMethod::invokeArgs() expects exactly 2 arguments, 1 given
invokeArgs 3 => ArgumentCountError: ReflectionMethod::invokeArgs() expects exactly 2 arguments, 3 given
invokeArgs int2 => TypeError: ReflectionMethod::invokeArgs(): Argument #2 ($args) must be of type array, int given
a()
invokeArgs ok => ok
invoke none => ArgumentCountError: ReflectionMethod::invoke() expects at least 1 argument, 0 given
invoke bool => TypeError: ReflectionMethod::invoke(): Argument #1 ($object) must be of type ?object, true given
a()
invoke ok => ok
invoke null => ReflectionException: Trying to invoke non static method C::a() without an object
priv()
NULL
string(53) "Trying to invoke abstract method AbstractClass::foo()"
string(53) "Trying to invoke abstract method AbstractClass::foo()"
string(53) "Trying to invoke abstract method AbstractClass::foo()"
"#.as_bytes(),
        0,
    );
}

#[test]
fn new_instance() {
    super::assert_php(
        r#"<?php
// ReflectionClass::newInstance*: non-public ctor, no ctor + args, and the
// internal-final-with-create_object refusal in newInstanceWithoutConstructor
class A {
    public function __construct($x = 1) { $this->x = $x; }
}
class B {
    private function __construct() {}
}
class C {}
abstract class D {}
interface I {}
trait T {}
enum E { case X; }
foreach ([['A', [5]], ['A', []], ['B', []], ['C', []], ['C', [1]]] as [$c, $args]) {
    try {
        $o = (new ReflectionClass($c))->newInstanceArgs($args);
        echo $c, ' ', get_class($o), ' ', $o->x ?? '-', "\n";
    } catch (Throwable $e) {
        echo $c, ' ', get_class($e), ': ', $e->getMessage(), "\n";
    }
}
var_dump((new ReflectionClass('A'))->newInstance(7)->x);
foreach (['D', 'I', 'T', 'E', 'Generator', 'WeakMap', 'Closure', 'DateTime', 'stdClass'] as $c) {
    try {
        echo $c, ' ', get_class((new ReflectionClass($c))->newInstanceWithoutConstructor()), "\n";
    } catch (Throwable $e) {
        echo $c, ' ', get_class($e), ': ', $e->getMessage(), "\n";
    }
}
"#,
        r#"
Deprecated: Creation of dynamic property A::$x is deprecated in /case.php on line 5
A A 5

Deprecated: Creation of dynamic property A::$x is deprecated in /case.php on line 5
A A 1
B ReflectionException: Access to non-public constructor of class B
C C -
C ReflectionException: Class C does not have a constructor, so you cannot pass any constructor arguments

Deprecated: Creation of dynamic property A::$x is deprecated in /case.php on line 5
int(7)
D D Error: Cannot instantiate abstract class D
I I Error: Cannot instantiate interface I
T T Error: Cannot instantiate trait T
E E Error: Cannot instantiate enum E
Generator Generator ReflectionException: Class Generator is an internal class marked as final that cannot be instantiated without invoking its constructor
WeakMap WeakMap ReflectionException: Class WeakMap is an internal class marked as final that cannot be instantiated without invoking its constructor
Closure Closure ReflectionException: Class Closure is an internal class marked as final that cannot be instantiated without invoking its constructor
DateTime DateTime
stdClass stdClass
"#.as_bytes(),
        0,
    );
}

#[test]
fn owned_constructor_arguments() {
    super::assert_php(
        super::shared::REFLECTION_OWNED_CONSTRUCTOR_ARGUMENTS,
        r#"drop:class
ConstructorArgumentPayload:ConstructorArgumentPayload
ConstructorArgumentPayload
drop:object
Method ConstructorArgumentPayload::missing() does not exist
1
drop:array
done
drop:failed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn owned_invocation_snapshots() {
    super::assert_php(
        super::shared::REFLECTION_OWNED_INVOCATION_SNAPSHOTS,
        r#"function,last
closure
method,tail
hole,end
static
named,last
named-method,last
warning:snapshotReference
11
21:21
function,last,closure,method,tail,hole,end,static
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn param_default_export() {
    super::assert_php(
        r#"<?php
// ReflectionParameter::__toString() exports the constant expression like
// ast_export: resolved class names get a leading `\`, `new` keeps its
// `()`, and the folded form of literals is printed
namespace N;

class Foo { const BAR = 1; }

function test(
    $p1 = new stdClass,
    $p2 = new SomeClass(new With, some: new Parameters),
    $c1 = Foo::BAR,
    $c2 = \Foo::BAR,
    $c3 = PHP_INT_MAX,
    $c4 = \PHP_INT_MAX,
    $c5 = 1 + 2,
    $c6 = true ? 1 : 2,
    $c7 = [1 + 2 => 'a'],
    $c8 = 'a' . 'b',
    $c9 = ~5,
    $c10 = [1, 2][0],
    $c11 = !true,
    $c12 = (int) '5',
    $c13 = new namespace\Q,
    $c14 = namespace\Q::C
) {}

foreach ((new \ReflectionFunction('N\test'))->getParameters() as $p) {
    echo $p, "\n";
}
"#,
        r#"Parameter #0 [ <optional> $p1 = new \N\stdClass() ]
Parameter #1 [ <optional> $p2 = new \N\SomeClass(new \N\With(), some: new \N\Parameters()) ]
Parameter #2 [ <optional> $c1 = \N\Foo::BAR ]
Parameter #3 [ <optional> $c2 = \Foo::BAR ]
Parameter #4 [ <optional> $c3 = N\PHP_INT_MAX ]
Parameter #5 [ <optional> $c4 = PHP_INT_MAX ]
Parameter #6 [ <optional> $c5 = 3 ]
Parameter #7 [ <optional> $c6 = 1 ]
Parameter #8 [ <optional> $c7 = [3 => 'a'] ]
Parameter #9 [ <optional> $c8 = 'ab' ]
Parameter #10 [ <optional> $c9 = -6 ]
Parameter #11 [ <optional> $c10 = 1 ]
Parameter #12 [ <optional> $c11 = false ]
Parameter #13 [ <optional> $c12 = 5 ]
Parameter #14 [ <optional> $c13 = new \N\Q() ]
Parameter #15 [ <optional> $c14 = \N\Q::C ]
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn param_default_missing() {
    super::assert_php(
        r#"<?php
// A parameter without a fetchable default throws from getDefaultValue(),
// isDefaultValueConstant() and getDefaultValueConstantName(): a required
// parameter, and an internal function carrying userland arginfo
function required($a) {}

foreach (['getDefaultValue', 'isDefaultValueConstant', 'getDefaultValueConstantName'] as $m) {
    try {
        var_dump((new ReflectionParameter('required', 'a'))->$m());
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}

$closure = function ($b = 0) {};
$rp = (new ReflectionObject($closure))->getMethod('__invoke')->getParameters()[0];
var_dump($rp->isDefaultValueAvailable());
try {
    var_dump($rp->getDefaultValue());
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
echo (new ReflectionObject($closure))->getMethod('__invoke'), "\n";

// an internal function's arginfo default does resolve
$tz = (new ReflectionMethod('DateTimeZone', 'listIdentifiers'))->getParameters()[0];
var_dump($tz->isDefaultValueConstant(), $tz->getDefaultValueConstantName(), $tz->getDefaultValue());
"#,
        r#"Internal error: Failed to retrieve the default value
Internal error: Failed to retrieve the default value
Internal error: Failed to retrieve the default value
bool(false)
Internal error: Failed to retrieve the default value
Method [ <internal> public method __invoke ] {

  - Parameters [1] {
    Parameter #0 [ <optional> $b = <default> ]
  }
}

bool(true)
string(17) "DateTimeZone::ALL"
int(2047)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn param_get_class_errors() {
    super::assert_php(
        r#"<?php
// ReflectionParameter::getClass() resolves self/parent against the function
// scope and throws when they cannot be resolved
$fn1 = function (self $x) {};
try {
    (new ReflectionFunction($fn1))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

$fn2 = function (parent $x) {};
try {
    (new ReflectionFunction($fn2))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

class Test {}
$fn3 = (function (parent $x) {})->bindTo(new Test, Test::class);
try {
    (new ReflectionFunction($fn3))->getParameters()[0]->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

function missing(NonExistingClass $na) {}
try {
    (new ReflectionParameter('missing', 'na'))->getClass();
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

class HasParent extends Test {
    function m(self $a, parent $b) {}
}
$ps = (new ReflectionMethod(HasParent::class, 'm'))->getParameters();
echo $ps[0]->getClass()->name, "\n";
echo $ps[1]->getClass()->name, "\n";

// an untyped parameter allows null
function untyped($x) {}
var_dump((new ReflectionParameter('untyped', 'x'))->allowsNull());
"#,
        r#"
Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 6
Parameter uses "self" as type but function is not a class member

Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 13
Parameter uses "parent" as type but function is not a class member

Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 21
Parameter uses "parent" as type although class does not have a parent

Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 28
Class "NonExistingClass" does not exist

Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 37
HasParent

Deprecated: Method ReflectionParameter::getClass() is deprecated since 8.0, use ReflectionParameter::getType() instead in /case.php on line 38
Test
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn param_nullable_deprecation_line() {
    super::assert_php(
        r#"<?php
// The implicit-nullable deprecation points at the parameter's own line, not
// the line the function declaration started on
function multi(A $a,
               $b,
               ?C $c = null,
               array $h = null) {}

function one(array $h = null) {}

class K {
    public function m(A $a,
                      string $s = null) {}
}
"#,
        r#"
Deprecated: multi(): Implicitly marking parameter $h as nullable is deprecated, the explicit nullable type must be used instead in /case.php on line 7

Deprecated: one(): Implicitly marking parameter $h as nullable is deprecated, the explicit nullable type must be used instead in /case.php on line 9

Deprecated: K::m(): Implicitly marking parameter $s as nullable is deprecated, the explicit nullable type must be used instead in /case.php on line 13
"#.as_bytes(),
        0,
    );
}

#[test]
fn parent_property_hooks() {
    super::assert_php(
        r#"<?php
// parent::$prop::get()/set() inside a hook: the parent's hook runs, or its
// backing slot is used when the parent property has no hook
class A {
    public $prop;
}
class B extends A {
    public $prop {
        get {
            echo __FUNCTION__, "\n";
            return parent::$prop::get();
        }
        set {
            echo __FUNCTION__, "\n";
            parent::$prop::set($value);
        }
    }
}
$b = new B();
(new ReflectionProperty(B::class, 'prop'))->getHook(PropertyHookType::Set)->invoke($b, 43);
var_dump((new ReflectionProperty(B::class, 'prop'))->getHook(PropertyHookType::Get)->invoke($b));

class C {
    public $p = 5;
}
class D extends C {
    public $p {
        get { return parent::$p::get() * 2; }
        set { parent::$p::set($value); }
    }
}
$d = new D();
var_dump($d->p);
$d->p = 21;
var_dump($d->p);

class E {
    public $p {
        get { echo "E::get\n"; return 7; }
        set { echo "E::set\n"; }
    }
}
class F extends E {
    public $p {
        get { echo "F::get\n"; return parent::$p::get(); }
        set { echo "F::set\n"; parent::$p::set($value); }
    }
}
$f = new F();
var_dump($f->p);
$f->p = 1;
"#,
        b"$prop::set\n$prop::get\nint(43)\nint(0)\nint(42)\nF::get\nE::get\nint(7)\nF::set\nE::set\n",
        0,
    );
}

#[cfg(feature = "ext-pdo-mysql")]
#[test]
fn pdo_driver_ownership() {
    super::assert_php(
        r#"<?php
// requires: pdo_mysql
// A driver class belongs to its extension, while PDO's base classes stay in PDO.
foreach (['PDO', 'pdo_mysql'] as $module) {
    $extension = new ReflectionExtension($module);
    echo $extension->getName(), ':', json_encode($extension->getClassNames()), "\n";
}
$driver = new ReflectionClass(Pdo\Mysql::class);
var_dump($driver->getExtensionName(), $driver->isInternal());
"#,
        r#"PDO:["PDOException","PDO","PDOStatement","PDORow"]
pdo_mysql:["Pdo\\Mysql"]
string(9) "pdo_mysql"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_defaults() {
    super::assert_php(
        super::shared::REFLECTION_PROPERTY_DEFAULTS,
        b"foo has=1 NULL\nbar has=1 string(3) \"baz\"\ns1 has=1 NULL\ns2 has=1 int(1234)\nv1 has=0 \nDeprecated: ReflectionProperty::getDefaultValue() for a property without a default value is deprecated, use ReflectionProperty::hasDefaultValue() to check if the default value exists in /case.php on line 21\nNULL\nv2 has=1 int(1234)\nn1 has=0 \nDeprecated: ReflectionProperty::getDefaultValue() for a property without a default value is deprecated, use ReflectionProperty::hasDefaultValue() to check if the default value exists in /case.php on line 21\nNULL\nn2 has=1 NULL\nast has=1 int(4)\nrt has=1 int(42)\n\nDeprecated: Creation of dynamic property T::$dyn is deprecated in /case.php on line 24\nbool(false)\n\nDeprecated: ReflectionProperty::getDefaultValue() for a property without a default value is deprecated, use ReflectionProperty::hasDefaultValue() to check if the default value exists in /case.php on line 27\nNULL\n\nDeprecated: Method ReflectionProperty::setAccessible() is deprecated since 8.5, as it has no effect since PHP 8.1 in /case.php on line 28\n\nDeprecated: Method ReflectionMethod::setAccessible() is deprecated since 8.5, as it has no effect since PHP 8.1 in /case.php on line 29\ndone\n",
        0,
    );
}

#[test]
fn property_exists() {
    super::assert_php(
        r#"<?php
// property_exists: an ancestor's private property is invisible
// (`properties_info` lookup + `property_info->ce == ce` check)
class A { private $a; protected $b; public $c; }
class B extends A { private $c2; public $d; }
class C extends B {}
foreach ([['C', 'a'], ['C', 'b'], ['C', 'c'], ['C', 'c2'], ['C', 'd'], ['C', 'x'],
          ['A', 'a'], ['B', 'a'], ['B', 'c2']] as [$cl, $p]) {
    printf("%s::%s = %s\n", $cl, $p, var_export(property_exists($cl, $p), true));
}
$o = new C;
$o->dyn = 1;
printf("obj dyn = %s\n", var_export(property_exists($o, 'dyn'), true));
printf("obj priv = %s\n", var_export(property_exists($o, 'a'), true));
"#,
        r#"C::a = false
C::b = true
C::c = true
C::c2 = false
C::d = true
C::x = false
A::a = true
B::a = false
B::c2 = true

Deprecated: Creation of dynamic property C::$dyn is deprecated in /case.php on line 12
obj dyn = true
obj priv = false
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_flags() {
    super::assert_php(
        r#"<?php
// ReflectionProperty: mangled names, getModifiers modifier bit values,
// isDynamic, virtual/abstract hooked properties, abstract methods are user
class C {
    public $a;
    protected $b;
    private $c;
    public static $s;
    public readonly int $ro;
    public private(set) int $ps;
    public protected(set) int $pts;
    public int $v { get => 1; }
    protected string $h { get => "x"; }
    public string $both { get => $this->both; set => strtolower($value); }
}
abstract class D {
    abstract public function am();
    abstract public int $ab { get; }
}
foreach ((new ReflectionClass('C'))->getProperties() as $p) {
    printf(
        "%s mod=%d mangled=%s dyn=%d def=%d\n",
        $p->getName(),
        $p->getModifiers(),
        addcslashes($p->getMangledName(), "\0..\37"),
        $p->isDynamic(),
        $p->isDefault()
    );
}
foreach ((new ReflectionClass('D'))->getProperties() as $p) {
    printf("%s mod=%d virt=%d abs=%d\n", $p->getName(), $p->getModifiers(), $p->isVirtual(), $p->isAbstract());
}
echo new ReflectionProperty('C', 'v');
echo new ReflectionProperty('C', 'ps');
echo new ReflectionProperty('C', 'ro');
echo new ReflectionProperty('D', 'ab');
echo new ReflectionMethod('D', 'am');
$o = new C;
$o->dyn = 5;
$dp = new ReflectionProperty($o, 'dyn');
printf("%s mod=%d mangled=%s dyn=%d def=%d\n", $dp->getName(), $dp->getModifiers(), $dp->getMangledName(), $dp->isDynamic(), $dp->isDefault());
echo new ReflectionProperty($o, 'dyn');
echo (new ReflectionMethod('D', 'am'))->isUserDefined() ? "user\n" : "internal\n";
try {
    D::am();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
$rc = new ReflectionClass('C');
echo count($rc->getProperties(0)), " ", count($rc->getProperties(ReflectionProperty::IS_PUBLIC)), " ",
    count($rc->getProperties(ReflectionProperty::IS_VIRTUAL)), "\n";
echo implode(",", Reflection::getModifierNames(ReflectionMethod::IS_STATIC | ReflectionMethod::IS_PUBLIC)), "\n";
echo implode(",", Reflection::getModifierNames(ReflectionProperty::IS_VIRTUAL)), "\n";
"#,
        r#"a mod=1 mangled=a dyn=0 def=1
b mod=2 mangled=\000*\000b dyn=0 def=1
c mod=4 mangled=\000C\000c dyn=0 def=1
s mod=17 mangled=s dyn=0 def=1
ro mod=2177 mangled=ro dyn=0 def=1
ps mod=4129 mangled=ps dyn=0 def=1
pts mod=2049 mangled=pts dyn=0 def=1
v mod=513 mangled=v dyn=0 def=1
h mod=514 mangled=\000*\000h dyn=0 def=1
both mod=1 mangled=both dyn=0 def=1
ab mod=577 virt=1 abs=1
Property [ public virtual int $v { get; } ]
Property [ final public private(set) int $ps ]
Property [ public protected(set) readonly int $ro ]
Property [ abstract public virtual int $ab { get; } ]
Method [ <user> abstract public method am ] {
  @@ /case.php 17 - 17
}

Deprecated: Creation of dynamic property C::$dyn is deprecated in /case.php on line 39
dyn mod=1 mangled=dyn dyn=1 def=0
Property [ <dynamic> public $dyn ]
user
Cannot call abstract method D::am()
0 7 2
public,static
virtual
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_get_value() {
    super::assert_php(
        r#"<?php
// ReflectionProperty::getValue: too many args on a static property is a
// TypeError, a missing instance is a TypeError naming the argument, and an
// unrelated object is a ReflectionException.
class T {
    public $pub;
    public static $stat = "static property";
    protected $prot = 4;
}
$instance = new T;
$stat = new ReflectionProperty('T', 'stat');
try {
    var_dump($stat->getValue($instance, true));
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump((new ReflectionProperty('T', 'prot'))->getValue($instance));
$pub = new ReflectionProperty('T', 'pub');
class Other {}
try {
    var_dump($pub->getValue(new Other));
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    var_dump($pub->getValue());
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"ReflectionProperty::getValue() expects at most 1 argument, 2 given
int(4)
Given object is not an instance of the class this property was declared in
ReflectionProperty::getValue(): Argument #1 ($object) must be provided for instance properties
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_hooks() {
    super::assert_php(
        r#"<?php
// ReflectionProperty hooks: getHooks/getHook/hasHook return the hook
// functions as ReflectionMethod objects named `$prop::get`/`$prop::set`;
// getValue/setValue go through the hooks while getRawValue/setRawValue
// bypass them; a virtual property has no backing store.
class Test {
    public $plain;
    public $both { get {} set {} }
    public $getOnly { get {} }
    public $backed { get { return $this->backed; } set { $this->backed = $value; } }
    public $virtual { get => 42; }
}
$r = new ReflectionClass('Test');
foreach ($r->getProperties() as $p) {
    printf("%s hooks=%d virtual=%d hasDefault=%d\n",
        $p->getName(), $p->hasHooks(), $p->isVirtual(), $p->hasDefaultValue());
    foreach ($p->getHooks() as $kind => $m) {
        printf("  %s %s::%s\n", $kind, $m->getDeclaringClass()->getName(), $m->getName());
    }
    var_dump($p->hasHook(PropertyHookType::Get));
}
$o = new Test;
$both = new ReflectionProperty('Test', 'both');
$both->setValue($o, 7);
$backed = new ReflectionProperty('Test', 'backed');
$backed->setRawValue($o, 9);
var_dump($backed->getRawValue($o));
$virtual = new ReflectionProperty('Test', 'virtual');
try {
    $virtual->setRawValue($o, 1);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $virtual->setRawValueWithoutLazyInitialization($o, 1);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
$get = $both->getHook(PropertyHookType::Get);
var_dump($get instanceof ReflectionMethod, $get->getName());
var_dump($both->getHook(PropertyHookType::Set) instanceof ReflectionMethod);
"#,
        r#"plain hooks=0 virtual=0 hasDefault=1
bool(false)
both hooks=1 virtual=1 hasDefault=0
  get Test::$both::get
  set Test::$both::set
bool(true)
getOnly hooks=1 virtual=1 hasDefault=0
  get Test::$getOnly::get
bool(true)
backed hooks=1 virtual=0 hasDefault=1
  get Test::$backed::get
  set Test::$backed::set
bool(true)
virtual hooks=1 virtual=1 hasDefault=0
  get Test::$virtual::get
bool(true)
int(9)
Property Test::$virtual is read-only
Can not use setRawValueWithoutLazyInitialization on virtual property Test::$virtual
bool(true)
string(10) "$both::get"
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_is_initialized() {
    super::assert_php(
        r#"<?php
// ReflectionProperty::isInitialized: static/declared/dynamic/unset, and the
// declaring-class check that throws ReflectionException for a foreign object
#[AllowDynamicProperties]
class A {
    public static ?string $s;
    public ?int $iv = null;
    public ?int $i;
    private int $p;
}

class B extends A {}

var_dump((new ReflectionProperty(A::class, 's'))->isInitialized());
var_dump((new ReflectionProperty(A::class, 'iv'))->isInitialized(new A));

$a = new A;
var_dump((new ReflectionProperty($a, 'iv'))->isInitialized($a));
var_dump((new ReflectionProperty($a, 'i'))->isInitialized($a));

$a->d = null;
$rp = new ReflectionProperty($a, 'd');
var_dump($rp->isInitialized($a));
unset($a->d);
var_dump($rp->isInitialized($a));

// B inherits $i from A, so $a (an A) satisfies the declaring class
var_dump((new ReflectionProperty('B', 'i'))->isInitialized($a));

try {
    (new ReflectionProperty('B', 'i'))->isInitialized(new stdClass);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}

try {
    (new ReflectionProperty('A', 'i'))->isInitialized();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

class WithMagic {
    public $prop;
    public int $intProp;
    public function __isset($name) {
        echo "__isset($name)\n";
        return true;
    }
}

$obj = new WithMagic;
unset($obj->prop);
var_dump((new ReflectionProperty('WithMagic', 'prop'))->isInitialized($obj));
var_dump((new ReflectionProperty('WithMagic', 'intProp'))->isInitialized($obj));
"#,
        r#"bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
Given object is not an instance of the class this property was declared in
ReflectionProperty::isInitialized(): Argument #1 ($object) must be provided for instance properties
bool(false)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn property_lookup() {
    super::assert_php(
        r#"<?php
// ReflectionClass::getProperty honors dynamic props and `Base::$name`;
// getStaticPropertyValue throws when the property is missing
class Base {
    public $foo;
}
class Demo extends Base {}
$r = new ReflectionClass(Demo::class);
echo $r->getProperty('foo')->getName(), "\n";
echo $r->getProperty('Base::$foo')->getDeclaringClass()->getName(), "\n";
$o = new Demo;
$o->dyn = 1;
echo (new ReflectionClass($o))->getProperty('dyn')->isDynamic() ? "dynamic\n" : "not\n";
foreach (['Base::$nope', 'nope', 'Other::$foo'] as $n) {
    try {
        $r->getProperty($n);
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
$rc = new ReflectionClass('stdClass');
try {
    $rc->getStaticPropertyValue('nope');
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $rc->setStaticPropertyValue('nope', 1);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"foo

Fatal error: Uncaught ReflectionException: Property Base::$$foo does not exist in /case.php:10
Stack trace:
#0 /case.php(10): ReflectionClass->getProperty('Base::$foo')
#1 {main}
  thrown in /case.php on line 10
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn property_private_parent() {
    super::assert_php(
        r#"<?php
// A parent's private property is not reachable through the child class, and a
// child's private property shadows the parent's in the mangled name.
class ParentClass {
    public $public = 'parent_public';
    private $private = 'parent_private';
    private $parentOnly = 'parent_only_private';
}
class ChildClass extends ParentClass {
    private $private = 'child_private';
}
$r = new ReflectionProperty('ChildClass', 'private');
echo $r->getMangledName(), "\n";
foreach (['parentOnly'] as $p) {
    try {
        new ReflectionProperty('ChildClass', $p);
        echo "ERROR: should have failed\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        new ReflectionProperty(new ChildClass(), $p);
        echo "ERROR: should have failed\n";
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(array_key_exists($r->getMangledName(), (array) new ChildClass()));
"#,
        b"\0ChildClass\0private\nProperty ChildClass::$parentOnly does not exist\nProperty ChildClass::$parentOnly does not exist\nbool(true)\n",
        0,
    );
}

#[test]
fn property_set_value() {
    super::assert_php(
        r#"<?php
// ReflectionProperty::setValue: a static property takes one argument (with a
// deprecation) or null + value, coerces to the declared type and writes
// through a bound reference; an instance property is written through
// write_property, so an unrelated object just gets a dynamic property.
class T {
    public $pub;
    public static $stat = "static";
    public static int $typed;
    protected $prot = 4;
}
$p = new ReflectionProperty('T', 'stat');
var_dump($p->getValue());
$p->setValue("NewValue");
var_dump($p->getValue());
$p->setValue(null, "Again");
var_dump($p->getValue());
$t = new ReflectionProperty('T', 'typed');
$t->setValue(null, "24");
var_dump($t->getValue());
try {
    $t->setValue(null, "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($t->getValue());
class Other {}
$o = new Other;
(new ReflectionProperty('T', 'pub'))->setValue($o, "dyn");
var_dump($o->pub);
$prot = new ReflectionProperty('T', 'prot');
$prot->setValue(new T, "NewValue");
var_dump($prot->getValue(new T));
"#,
        r#"string(6) "static"

Deprecated: Calling ReflectionProperty::setValue() with a single argument is deprecated in /case.php on line 14
string(8) "NewValue"
string(5) "Again"
int(24)
Cannot assign string to property T::$typed of type int
int(24)

Deprecated: Creation of dynamic property Other::$pub is deprecated in /case.php on line 29
string(3) "dyn"
int(4)
"#.as_bytes(),
        0,
    );
}

#[test]
fn prototype_inheritance() {
    super::assert_php(
        r#"<?php
// `prototype` in ReflectionMethod dumps: only a method that comes from a
// parent class gets the interface's prototype; one that entered the class
// from an interface keeps a NULL prototype, and interface inheritance never
// sets one.
interface I
{
    function f();
}
interface J extends I {}
class A
{
    function f() {}
}
class B extends A implements I {}
class X implements I
{
    public function f() {}
}
class Y extends X {}
abstract class Z implements I {}
class W extends Z
{
    public function f() {}
}
foreach ([['J', 'f'], ['B', 'f'], ['Y', 'f'], ['W', 'f'], ['Stringable', '__toString']] as [$c, $m]) {
    $r = new ReflectionMethod($c, $m);
    echo "== $c::$m has=", var_export($r->hasPrototype(), true), "\n", $r, "\n";
}
$r = new ReflectionMethod('ReflectionFunctionAbstract', '__toString');
echo "== ReflectionFunctionAbstract::__toString has=", var_export($r->hasPrototype(), true), "\n";
"#,
        r#"== J::f has=false
Method [ <user, inherits I> abstract public method f ] {
  @@ /case.php 8 - 8
}

== B::f has=true
Method [ <user, inherits A, prototype I> public method f ] {
  @@ /case.php 13 - 13
}

== Y::f has=true
Method [ <user, inherits X, prototype I> public method f ] {
  @@ /case.php 18 - 18
}

== W::f has=true
Method [ <user, overwrites I, prototype I> public method f ] {
  @@ /case.php 24 - 24
}

== Stringable::__toString has=false
Method [ <internal:Core> abstract public method __toString ] {

  - Parameters [0] {
  }
  - Return [ string ]
}

== ReflectionFunctionAbstract::__toString has=false
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reference() {
    super::assert_php(
        r#"<?php
// ReflectionReference::fromArrayElement returns an object only for a real
// reference element (rc=1 non-self-array refs are ignorable), throws for a
// missing key, and getId() is stable for the same reference.
$ary = [0, 1, 2, 3];
$ref2 =& $ary[2];
$ref3 =& $ary[3];
var_dump(ReflectionReference::fromArrayElement($ary, 0));
var_dump(ReflectionReference::fromArrayElement($ary, 1));
$r2 = ReflectionReference::fromArrayElement($ary, 2);
var_dump($r2 instanceof ReflectionReference);
$r3 = ReflectionReference::fromArrayElement($ary, 3);
var_dump($r2->getId() === $r2->getId());
var_dump($r2->getId() !== $r3->getId());
$ary2 = [&$ary[2], &$ref3];
var_dump($r2->getId() === ReflectionReference::fromArrayElement($ary2, 0)->getId());
var_dump($r3->getId() === ReflectionReference::fromArrayElement($ary2, 1)->getId());
try {
    ReflectionReference::fromArrayElement($ary, 9);
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
try {
    ReflectionReference::fromArrayElement([], []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
$a = [&$a];
var_dump(ReflectionReference::fromArrayElement($a, 0) instanceof ReflectionReference);
"#,
        r#"NULL
NULL
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
Array key not found
ReflectionReference::fromArrayElement(): Argument #2 ($key) must be of type string|int, array given
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reflection_ctor_handle_reuse() {
    super::assert_php(
        r#"<?php
// A reflection constructor that throws frees its object handle, so the next
// allocation reuses it (object store reuse order).
function test($class)
{
    try {
        $ref = new ReflectionClass($class);
    } catch (ReflectionException $e) {
        echo "e ", spl_object_id($e), "\n";
        return;
    }
    echo "ref ", spl_object_id($ref), "\n";
    $o = $ref->newInstance();
    echo "o ", spl_object_id($o), "\n";
}
class NoCtor {}
test('Nope');
test('NoCtor');
"#,
        b"e 2\nref 2\no 1\n",
        0,
    );
}

#[test]
fn reflection_object_dynamic_props() {
    super::assert_php(
        r#"<?php
// a dynamic property on a Reflected* object shows in var_dump (debug_info
// returns the declared slots plus the dynamic ones)
$rc = new ReflectionClass('stdClass');
$rc->x = 1;
var_dump($rc);

$m = new ReflectionMethod('DateTime', 'format');
$m->extra = [1, 2];
var_dump($m);
"#,
        r#"
Deprecated: Creation of dynamic property ReflectionClass::$x is deprecated in /case.php on line 5
object(ReflectionClass)#1 (2) {
  ["name"]=>
  string(8) "stdClass"
  ["x"]=>
  int(1)
}

Deprecated: Creation of dynamic property ReflectionMethod::$extra is deprecated in /case.php on line 9
object(ReflectionMethod)#2 (3) {
  ["name"]=>
  string(6) "format"
  ["class"]=>
  string(8) "DateTime"
  ["extra"]=>
  array(2) {
    [0]=>
    int(1)
    [1]=>
    int(2)
  }
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn static_property_types() {
    super::assert_php(
        r#"<?php
// getStaticPropertyValue()/setStaticPropertyValue() type checks
class Bug {
    private static $untyped;
    private static int $typed1;
    private static int $typed2 = 3;
}

$rc = new ReflectionClass(Bug::class);
var_dump($rc->getStaticPropertyValue('untyped'));
try {
    var_dump($rc->getStaticPropertyValue('typed1'));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($rc->getStaticPropertyValue('typed1', 1));
var_dump($rc->getStaticPropertyValue('typed2'));

class Test {
    public static $x;
    public static int $y = 2;
}
$rc = new ReflectionClass('Test');
try {
    $rc->setStaticPropertyValue("y", "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(Test::$y);
$rc->setStaticPropertyValue("y", "21");
var_dump(Test::$y);

Test::$x =& Test::$y;
try {
    $rc->setStaticPropertyValue("x", "foo");
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(Test::$y);
$rc->setStaticPropertyValue("x", "42");
var_dump(Test::$y);

// getStaticProperties() evaluates typed constant ASTs first
class Foo {
    const int CONST1 = C;
    public int $prop1 = Foo::CONST1;
}
define("C", "bar");
try {
    (new ReflectionClass(Foo::class))->getStaticProperties();
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
"#,
        r#"NULL
Typed property Bug::$typed1 must not be accessed before initialization
int(1)
int(3)
Cannot assign string to property Test::$y of type int
int(2)
int(21)
Cannot assign string to reference held by property Test::$y of type int
int(21)
int(42)
Cannot assign string to class constant Foo::CONST1 of type int
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn static_var_not_run() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"
Fatal error: Cannot use "self" when no class scope is active in /case.php on line 19
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn static_variables() {
    super::assert_php(
        r#"<?php
// getStaticVariables(): the declared initializer is the value before the
// function has run; `null` defaults render as `NULL`.
function test($a, $b = 1, $c = "") {
    static $var = 1;
}
var_dump((new ReflectionFunction("test"))->getStaticVariables());
class Test
{
    const A = 0;
    public function func()
    {
        static $a = array(self::A => 'a');
    }
}
print_r((new ReflectionMethod('Test', 'func'))->getStaticVariables());
"#,
        r#"array(1) {
  ["var"]=>
  int(1)
}
Array
(
    [a] => Array
        (
            [0] => a
        )

)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn static_variables_reference() {
    super::assert_php(
        r#"<?php
// getStaticVariables addrefs the storage: a `use (&$x)`-style reference into a
// static stays shared, so assigning through it is visible in the function
function foo() {
    $r = new ReflectionFunction(__FUNCTION__);
    $snapshot = $r->getStaticVariables()['a'];

    static $a = 42;
    var_dump($a);

    $staticVar = &$r->getStaticVariables()['a'];
    $staticVar = $snapshot;
}

foo();
foo();
"#,
        b"int(42)\nint(42)\n",
        0,
    );
}

#[test]
fn to_string_defaults_and_arginfo() {
    super::assert_php(
        r#"<?php
// `format_default_value` for property defaults (arrays, objects, enum cases),
// and `_function_parameter_string` returning early when `arg_info` is NULL.
enum E { case Bar; }
class Foo {
    public stdClass $a = new stdClass;
    public E $e = E::Bar;
    public array $arr = ['k' => [1, 2], 3];
    private function privateMethod() {}
}
class Child extends Foo {
    private function privateMethod() {}
}
echo new ReflectionClass('Foo'), new ReflectionClass('Child');
function noparams() {}
echo new ReflectionFunction('noparams');
echo (new ReflectionClass('Child'))->getMethod('privateMethod');
"#,
        r#"
Fatal error: New expressions are not supported in this context in /case.php on line 6
Stack trace:
#0 {main}
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn trait_aliases() {
    super::assert_php(
        super::shared::REFLECTION_TRAIT_ALIASES,
        r#"array(3) {
  ["m2"]=>
  string(5) "T2::m"
  ["nn"]=>
  string(5) "T1::n"
  ["n3"]=>
  string(5) "T1::n"
}
array(0) {
}
array(0) {
}
array(1) {
  ["renamed"]=>
  string(5) "T1::m"
}
T1T2
m,nn,n3,n,m2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn types() {
    super::assert_php(
        r#"<?php
// iterable is the Traversable|array alias in unions, a named type on its own;
// DNF `(A&B)` elements keep their parentheses
class A {}
class B {}
function f1(iterable $x): iterable {}
function f2(iterable|null $x): X|iterable|bool {}
function f3(): (X&Y)|(Z&Traversable)|Countable {}
function f4(): (A&B)|null {}
function f5(): A&B {}
function f6(): ?stdClass {}
function f7(): object|iterable {}
function f8(): ?iterable {}
foreach (['f1', 'f2', 'f3', 'f4', 'f5', 'f6', 'f7', 'f8'] as $f) {
    $rf = new ReflectionFunction($f);
    $t = $rf->getReturnType();
    echo get_class($t), ' ', $t, "\n";
    if ($t instanceof ReflectionNamedType) {
        echo '  name=', $t->getName(), ' null=', var_export($t->allowsNull(), true), "\n";
    }
}
echo (new ReflectionFunction('f1'))->getParameters()[0]->getType(), "\n";
echo (new ReflectionFunction('f2'))->getParameters()[0]->getType(), "\n";
"#,
        r#"ReflectionNamedType iterable
  name=iterable null=false
ReflectionUnionType X|Traversable|array|bool
ReflectionUnionType (X&Y)|(Z&Traversable)|Countable
ReflectionUnionType (A&B)|null
ReflectionIntersectionType A&B
ReflectionNamedType ?stdClass
  name=stdClass null=true
ReflectionUnionType Traversable|object|array
ReflectionNamedType ?iterable
  name=iterable null=true
iterable
Traversable|array|null
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn virtual_property_dump() {
    super::assert_php(
        r#"<?php
// A virtual (hook-only) property has no backing store: var_dump and the array
// cast skip it, while its get hook still answers normal reads.
class C {
    public int $v {
        get => 42;
    }
    public string $name = 'x';
}
$c = new C();
var_dump($c);
var_dump($c->v);
var_dump((array) $c);
$r = new ReflectionProperty(C::class, 'v');
var_dump($r->isVirtual(), $r->getMangledName());
"#,
        r#"object(C)#1 (1) {
  ["name"]=>
  string(1) "x"
}
int(42)
array(1) {
  ["name"]=>
  string(1) "x"
}
bool(true)
string(1) "v"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn zend_extension() {
    super::assert_php(
        r#"<?php
// No engine extension is loaded, so every name is
// reported as missing (NUL bytes included)
try {
    new ReflectionZendExtension("foo\0bar");
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
var_dump((new ReflectionClass('ReflectionZendExtension'))->getName());
var_dump((new ReflectionClass('ReflectionZendExtension'))->isInstantiable());
"#,
        b"Zend Extension \"foo\0bar\" does not exist\nstring(23) \"ReflectionZendExtension\"\nbool(true)\n",
        0,
    );
}
