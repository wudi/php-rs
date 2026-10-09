<?php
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
