<?php
interface Receivable {}
interface Tagged {}
class PlainValue implements Receivable {}
class TaggedValue extends PlainValue implements Tagged {}
class OtherValue implements Tagged {}
class TypedHolder {
    public Receivable $item;
    public function store($value): void { $this->item = $value; }
}
class NarrowHolder {
    public $prefix = 123;
    public (Receivable&Tagged)|int|null $item;
}
class OtherHolder {
    public Tagged $item;
}
function setItem($target, $value) {
    $target->item = $value;
}
function attempt($target, $value, $setter = false) {
    try {
        if ($setter) $target->store($value);
        else setItem($target, $value);
        echo 'stored ';
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
    echo get_debug_type($target->item), "\n";
}
$a = new PlainValue;
$b = new TaggedValue;
$c = new OtherValue;
$wide = new TypedHolder;
$narrow = new NarrowHolder;
$other = new OtherHolder;
foreach ([$wide, $narrow, $wide, $other, $narrow, $wide] as $holder) {
    foreach ([$b, $b, $a, $a, $c, $c, $b, null, 42, $b] as $value) {
        attempt($holder, $value);
    }
}
foreach ([$a, $a, $b, $c, $c, $a] as $value) attempt($wide, $value, true);
$wide->item = $b;
$other->item =& $wide->item;
attempt($wide, $a);
attempt($wide, $a, true);
var_dump($other->item === $b, $narrow->prefix);
unset($wide->item);
attempt($wide, $a);
var_dump($other->item === $b);
class Ranked {
    public int $rank = 2;
}
class IndirectRank {
    public function __get($name) { echo "read $name\n"; return 3; }
}
function compareRank($obj, $i) {
    if ($obj->rank < $i) echo "lower ";
    if ($i <= $obj->rank) echo "upper ";
    if ($obj->rank <= 2) echo "small ";
    if (1 < $obj->rank) echo "large ";
    echo "\n";
}
$row = new Ranked;
foreach ([1, 2, 3, 4, '4', 2.5] as $i) compareRank($row, $i);
$rank =& $row->rank;
$rank = 4;
compareRank($row, 3);
compareRank(new IndirectRank, 3);
unset($row->rank);
try {
    compareRank($row, 2);
} catch (Error $error) {
    echo $error->getMessage(), "\n";
}
function countToRank($row) {
    $i = 0;
    do {
        ++$i;
        if ($i === 50000) $row->rank = 50001;
    } while ($i < $row->rank);
    return $i;
}
$row = new Ranked;
for ($i = 0; $i < 2; ++$i) {
    $row->rank = 100000;
    var_dump(countToRank($row));
}
function rankResults($row, $limit) {
    $less = $row->rank < $limit;
    $limit = $limit <= $row->rank;
    return [$less, $limit, $row->rank < 5 && $limit, $row->rank <= 3 || $less];
}
$row->rank = 4;
foreach ([2, 4, 6, '3', 4.5] as $limit) {
    var_dump(rankResults($row, $limit));
}
$linked =& $row->rank;
$linked = 3;
var_dump(rankResults($row, 3), rankResults(new IndirectRank, 3));
