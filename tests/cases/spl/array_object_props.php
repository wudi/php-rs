<?php
// ArrayObject::ARRAY_AS_PROPS property handlers (ext/spl/spl_array.c)
class C extends ArrayObject {
    public $p = 'object property';
    private $x = 'secret';
    static function go($c) { var_dump($c->x); }
}
$ao = new C(['p' => 'array element', 'x' => 'public']);
$ao->setFlags(ArrayObject::ARRAY_AS_PROPS);
// a declared property wins; an invisible one falls back to the store
var_dump(isset($ao->p), $ao->p);
C::go($ao);
var_dump($ao->x);
unset($ao->p);
var_dump(isset($ao->p), $ao->p);
unset($ao->p);
var_dump(isset($ao->p));

// isset/empty on the store
$a = new ArrayObject(['b' => null, 37 => null]);
var_dump(isset($a['b']), isset($a[37]), isset($a['nope']));
var_dump(empty($a['b']), empty($a[37]), empty($a['nope']));
$b = new ArrayObject(['b' => '', 37 => false]);
var_dump(isset($b['b']), isset($b[37]), isset($b['nope']));
var_dump(empty($b['b']), empty($b[37]), empty($b['nope']));

// comparison looks at the store first
var_dump(new ArrayObject([0]) == new ArrayObject([1]));
var_dump(new ArrayObject([0]) == new ArrayObject([0]));
$c = new ArrayObject([0]);
$c->foo = 'bar';
var_dump(new ArrayObject([0]) == $c);

// get_mangled_object_vars skips SplFixedArray elements
$f = new SplFixedArray(2);
$f->x = 1;
var_dump(get_mangled_object_vars($f));

// seek rejects negative positions
$it = new ArrayIterator(range(0, 3));
try { $it->seek(-1); } catch (OutOfBoundsException $e) { echo $e->getMessage(), "\n"; }

// getConstants order
class Base { const BK = 'base'; const B2 = 2; }
class Derived extends Base { const K = 7; const K2 = 8; }
var_dump((new ReflectionClass('Derived'))->getConstants());
class GA { const GX = 1; const GY = 2; }
class GB extends GA { const GX = 10; }
var_dump((new ReflectionClass('GB'))->getConstants());
var_dump((new ReflectionClass('RecursiveArrayIterator'))->getConstants());
