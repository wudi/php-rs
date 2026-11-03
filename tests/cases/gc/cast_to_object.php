<?php
// Bug #78379: `(object)` on an array holds its array in a property, and the
// collection releases that array with its object. The handles of the objects
// allocated afterwards start where the freed ones left off.
class C
{
    public $p;

    public function __construct()
    {
        $this->p = (object) ["x" => [1]];
    }
}

#[AllowDynamicProperties]
class E
{
}

$e = new E();
$e->f = new E();
$e->f->e = $e;
$e->a = new C();
$e = null;
gc_collect_cycles();
var_dump(new C());
