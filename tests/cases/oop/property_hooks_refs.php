<?php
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
