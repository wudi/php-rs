<?php
// Rebinding validation (zend_valid_closure_binding), fromCallable's own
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
