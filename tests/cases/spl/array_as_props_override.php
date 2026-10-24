<?php
// ARRAY_AS_PROPS with overridden offset handlers: spl_array_read_property and
// friends fall back to offsetGet()/offsetSet()/offsetExists()/offsetUnset()
// (and an overridden offsetExists() makes property_exists() test truthiness).
class A extends ArrayObject
{
    public function __construct()
    {
        parent::__construct([], ArrayObject::ARRAY_AS_PROPS);
    }
    public function offsetExists($x): bool
    {
        echo "exists($x)\n";
        return parent::offsetExists($x);
    }
    public function offsetGet($x): mixed
    {
        echo "get($x)\n";
        return parent::offsetGet($x);
    }
    public function offsetSet($x, $v): void
    {
        echo "set($x)\n";
        parent::offsetSet($x, $v);
    }
    public function offsetUnset($x): void
    {
        echo "unset($x)\n";
        parent::offsetUnset($x);
    }
}
$a = new A;
$a->p = 1;
var_dump($a->p);
$a->n = null;
$q = $a->p;
var_dump(isset($a->p), empty($a->p), empty($a->n));
var_dump(property_exists($a, 'p'), property_exists($a, 'n'));
unset($a->p);
var_dump(isset($a->p));
