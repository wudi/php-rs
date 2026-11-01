<?php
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
