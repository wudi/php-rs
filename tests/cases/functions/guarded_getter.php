<?php
interface Result {}
class Value implements Result {}
class Store {
    public mixed $item = null;
    public int $misses = 0;
    function get(): Result {
        if (null !== $this->item) {
            return $this->item;
        }
        ++$this->misses;
        return $this->item = new Value;
    }
    function read() { return $this->get(); }
}
class HookStore extends Store {
    public mixed $item {
        get { echo "read\n"; return new Value; }
    }
}
class OverrideStore extends Store {
    function get(): Result { echo "override\n"; return new Value; }
}
function readStore($store) { return $store->get(); }
function consume(Result $a, Result $b) { return $a === $b; }
function pair($store) { return consume($store->get(), $store->get()); }
$s = new Store;
$first = readStore($s);
for ($i = 0; $i < 300; ++$i) {
    if ($first !== readStore($s) || $first !== $s->read() || !pair($s)) echo "wrong\n";
}
$s->item = null;
var_dump(pair($s), $s->misses, readStore($s) === $first);
$s->item = false;
try { readStore($s); } catch (TypeError $e) { echo "type\n"; }
$ref =& $s->item;
$ref = null;
var_dump(readStore($s) === $ref, $s->misses);
var_dump(readStore(new HookStore) instanceof Result);
var_dump(readStore(new OverrideStore) instanceof Result);
unset($s->item);
try { readStore($s); } catch (Error $e) { echo "unset\n"; }
class LazyValue {
    public $cached = 0;
    function read() {
        if ($this->cached !== null) return $this->cached;
        return 'miss';
    }
}
function value($obj) { return $obj->read(); }
$l = new LazyValue;
for ($i = 0; $i < 300; ++$i) value($l);
foreach ([false, '', 0, [1], null] as $v) {
    $l->cached = $v;
    var_dump(value($l));
}
