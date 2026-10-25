<?php
// `spl_array_method` sorts `spl_array_get_hash_table()` directly, so when the
// store is an object's property table the sort reorders *that* table: the
// backing object (and every view of it) iterates in the sorted order while the
// values stay in their slots. ArrayIterator over an ArrayObject follows the
// ArrayObject's store (SPL_ARRAY_USE_OTHER).
class C
{
    public $x = 'b';
    public $z = 'c';
    public $a = 'a';
    private $b = 'aa';
}

$c = new C();
$ao = new ArrayObject($c);
$ao->asort();
var_dump($c);
foreach ($c as $k => $v) {
    echo "$k=$v\n";
}
echo json_encode($c), "\n";
echo serialize($c), "\n";

$o = (object)['a' => 2, 'b' => 1];
$ao2 = new ArrayObject($o);
$ao2->ksort(SORT_DESC);
var_dump($ao2->getArrayCopy());
var_dump($o);

// an array store keeps its own order; the ArrayObject sharing it follows
$arr = ['x' => 2, 'y' => 1];
$ao3 = new ArrayObject($arr);
$it = new ArrayIterator($ao3);
$ao3->asort();
var_dump($it->getArrayCopy(), $arr);
