<?php
// spl_array_get_hash_table_ptr runs zend_lazy_object_init() on an uninitialized
// lazy proxy backing store, so the first element access realizes it. The
// debug view and the getFlags/getIteratorClass accessors never reach the hash
// table, so they leave the proxy uninitialized.
class C {
    public int $a = 1;
}
$r = new ReflectionClass(C::class);
$make = function () use ($r) {
    return $r->newLazyProxy(function ($o) {
        echo "init\n";
        return new C;
    });
};

$p = $make();
$ao = new ArrayObject($p);
var_dump($ao);          // debug: proxy stays uninitialized
var_dump($ao['a']);     // store access: initialized
var_dump($ao);

$q = $make();
$it = new ArrayIterator($q);
var_dump($it->count()); // count() goes through get_hash_table
var_dump($q->a);

$s = $make();
$cast = new ArrayObject($s);
$arr = (array) $cast;   // ARRAY_CAST duplicates the store
var_dump(count($arr));
