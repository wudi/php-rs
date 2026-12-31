#[test]
fn dynamic_paren() {
    super::assert_php(
        r#"<?php
// `(expr)(args)` is AST_CALL: the callee is evaluated once and called
// dynamically. It must not be compiled as a method/static call (that shape is
// `$o->m(args)` / `C::m(args)` only).
class D {
    private $isEqual;
    public $plain = 'strlen';
    public $notCallable = 42;
    public $arr;
    public $inv;
    public $unset;
    public static $sname = 'strlen';
    const NAME = 'strlen';
    public function __construct() {
        $this->isEqual = fn($x) => "got $x";
        $this->arr = [$this, 'm'];
        $this->inv = new Invoker;
    }
    public function m($x) { return "m($x)"; }
    public function go($a)  { return ($this->isEqual)($a); }
    public function go2($a) { return $this->isEqual($a); }
    public function viaString()   { return ($this->plain)('abc'); }
    public function viaArray()    { return ($this->arr)(2); }
    public function viaInvoke()   { return ($this->inv)(3); }
    public function viaStaticConst() { return (self::NAME)('abcd'); }
    public function viaStaticProp()  { return (self::$sname)('abcde'); }
    public function viaNotCallable() { return ($this->notCallable)(6); }
    public function viaUnset()    { return ($this->unset)(6); }
}
class Invoker { public function __invoke($x) { return "invoke($x)"; } }

$d = new D(fn($x) => "got $x");
var_dump($d->go(1));
// `$this->isEqual($a)` with no property named isEqual is a method call
try { var_dump($d->go2(2)); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }

var_dump($d->viaString());
var_dump($d->viaArray());
var_dump($d->viaInvoke());
var_dump($d->viaStaticConst());
var_dump($d->viaStaticProp());
try { $d->viaNotCallable(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { $d->viaUnset(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }

// top-level parenthesised callees
function fn1($x) { return "fn1($x)"; }
var_dump(("strlen")("abc"));
var_dump(('fn1')(10));
var_dump(([new D, 'm'])(11));
var_dump((new Invoker)(12));

// nesting
$f = fn($x) => $x * 2;
var_dump((($f))(13));
var_dump((((('fn1'))))(14));

// static-method-family callables
class S {
    public static function sm($x) { return "sm($x)"; }
    public function im($x) { return "im($x)"; }
}
var_dump(([S::class, 'sm'])(20));
var_dump((['S', 'sm'])(21));
var_dump(('S::sm')(22));
var_dump(([new S, 'im'])(23));

// non-callable values use the runtime error text
try { (42)(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { (1.5)(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { (true)(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { (null)(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { ([])(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { ((object)[])(1); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }

// the callee is evaluated exactly once
function bump(&$n) { $n++; return fn($x) => "bump$x"; }
$n = 0;
var_dump((bump($n))(30));
var_dump($n);

// named/spread arguments reach the dynamic target
function named($a, $b) { return "named($a,$b)"; }
var_dump((('named'))(b: 2, a: 1));
var_dump((('named'))(...[1, 2]));
"#,
        r#"string(5) "got 1"
Error: Call to undefined method D::isEqual()
int(3)
string(4) "m(2)"
string(9) "invoke(3)"
int(4)
int(5)
Error: Value of type int is not callable
Error: Value of type null is not callable
int(3)
string(7) "fn1(10)"
string(5) "m(11)"
string(10) "invoke(12)"
int(26)
string(7) "fn1(14)"
string(6) "sm(20)"
string(6) "sm(21)"
string(6) "sm(22)"
string(6) "im(23)"
Error: Value of type int is not callable
Error: Value of type float is not callable
Error: Value of type bool is not callable
Error: Value of type null is not callable
Error: Array callback must have exactly two elements
Error: Object of type stdClass is not callable
string(6) "bump30"
int(1)
string(10) "named(1,2)"
string(10) "named(1,2)"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn this_as_by_ref_arg() {
    super::assert_php(
        r#"<?php
// compile.c:3852: $this compiles to FETCH_THIS + SEND_VAR_EX, so it can
// be passed to a by-ref parameter. WP_Upgrader::init() does exactly this:
// $this->skin->set_upgrader($this).
class Skin {
    public $upgrader;
    function set_upgrader(&$u) {
        $this->upgrader =& $u;
        echo "by-ref: ", get_class($this->upgrader), "\n";
    }
}
class Upgrader {
    public $skin;
    function __construct() { $this->skin = new Skin(); }
    function init() { $this->skin->set_upgrader($this); }
}
(new Upgrader())->init();

// A by-value parameter still receives the object, not a reference to it.
function by_value($o) { echo "by-value: ", get_class($o), "\n"; }
class Holder {
    function go() { by_value($this); }
}
(new Holder())->go();

// Modifying the object through the stored reference is visible to the caller.
class Counter {
    public $n = 0;
    public $skin;
    function __construct() { $this->skin = new Skin(); }
    function init() { $this->skin->set_upgrader($this); }
}
$c = new Counter();
$c->init();
$c->skin->upgrader->n = 7;
var_dump($c->n);
"#,
        b"by-ref: Upgrader\nby-value: Holder\nby-ref: Counter\nint(7)\n",
        0,
    );
}
