<?php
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
