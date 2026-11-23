<?php
// `$o->prop = $v` with a literal name takes the cached-slot path, including
// the result-unused form that moves the value into the slot.
class A
{
    public $x;
    public $y = 1;
}

$a = new A;
// a reference in the slot must still be written through, not replaced
$r = &$a->x;
$a->x = 5;
echo $r, "\n";
var_dump($a->x);
unset($r);

// the assignment result is the assigned value
var_dump($a->x = 7);
echo $a->x, "\n";

// dynamic names keep the general path, still writing through the reference
$name = 'y';
$a->$name = 3;
echo $a->y, "\n";
$r2 = &$a->y;
$a->$name = 4;
echo $r2, "\n";

// assigning a reference copies its value
$v = 9;
$ref = &$v;
$a->x = $ref;
echo $a->x, "\n";
$a->x = 11;
echo $v, "\n";
echo "done\n";
