<?php
class TempHolder {
    public int $number = 0;
    public mixed $value = null;
}
class TempObserver {
    function __construct(public string $label) {}
    function __destruct() { echo "drop $this->label\n"; }
}
class TempSetter {
    public int $number { set { echo "set $value\n"; } }
}
function identityValue($v) { return $v; }
function assignNumber($o, $v) { $o->number = identityValue($v); }
function assignValue($o, $v) { $o->value = identityValue($v); }
function &returnAlias(&$v) { return $v; }
$o = new TempHolder;
foreach ([1, 2, '3', 'bad', 4, 5] as $v) {
    try {
        assignNumber($o, $v);
    } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    var_dump($o->number);
}
assignNumber(new TempSetter, 7);
$alias =& $o->number;
assignNumber($o, 9);
var_dump($alias);
$rows = [[1], [2], new TempObserver('shared'), 4];
foreach ($rows as $row) {
    assignValue($o, $row);
    $copy = $o->value;
    echo is_array($copy) ? $copy[0] : ($copy instanceof TempObserver ? $copy->label : $copy), "\n";
}
unset($rows);
assignValue($o, new TempObserver('unique'));
assignValue($o, 12);
echo "stored\n";
$x = 21;
for ($i = 0; $i < 3; ++$i) {
    $o->value = returnAlias($x);
    ++$x;
    var_dump($o->value, $x);
}
$copy =& $alias;
$copy = $o->value;
var_dump($alias);
foreach ([PHP_INT_MAX, 1.5, 3] as $v) {
    $sum = $v + 1;
    var_dump($sum);
}
$sum =& $alias;
$sum = $x + 2;
var_dump($alias);
