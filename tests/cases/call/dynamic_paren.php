<?php
// `(expr)(args)` is ZEND_AST_CALL: the callee is evaluated once and called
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
