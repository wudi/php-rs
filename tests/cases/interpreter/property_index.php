<?php
class IndexTable {
    public function __construct(public $rows) {}
    public function at($key) { return $this->rows[$key]; }
    public function first() { return $this->rows[0]; }
}
class ShiftedTable { public $pad = 1; public $rows = [5, 7]; }
class HookTable {
    public int $calls = 0;
    public array $rows { get { ++$this->calls; return [8]; } }
}
function readTable($table, $key) { return $table->rows[$key]; }
function wrappedRead($table, $key) {
    try { return readTable($table, $key); }
    catch (Throwable $e) { return get_class($e); }
}
$a = new IndexTable([10, 20, null, false, 0.25]);
$b = new ShiftedTable;
$sum = 0;
for ($i = 0; $i < 400; ++$i) {
    $sum += $a->at($i & 1) + $a->first() + readTable(($i & 2) ? $a : $b, $i & 1);
}
var_dump($sum);
$hook = new HookTable;
var_dump(readTable($hook, 0), $hook->calls);
set_error_handler(function ($severity, $message) use ($a) {
    echo $message, "\n";
    $a->rows = [91];
    return true;
});
foreach ([0, 1, 2, 3, 4, 5, -1, PHP_INT_MAX, '0', 'id', 1.5, [], null] as $key) {
    $a->rows = [10, 20, null, false, 0.25];
    var_dump(wrappedRead($a, $key), $a->first());
}
restore_error_handler();
$a->rows = [[12], 'abc', (object)['v' => 7]];
$copy = $a->at(0);
$copy[0] = 33;
var_dump($copy, $a->first(), $a->at(1), $a->at(2)->v);
$cell = 42;
$a->rows = [&$cell];
$old = $a->first();
$cell = 77;
var_dump($old, $a->first());
$alias =& $a->rows;
$alias = [5 => 17, 'id' => 29];
var_dump($a->at(5), readTable($a, 'id'));
$alias = 'ab';
var_dump($a->at(-1));
$alias = new ArrayObject([34]);
var_dump($a->first());

class Catalog {
    public $pad = 0;
    public function __construct(public $values) {}
    public function items(): array { return $this->values; }
}
class OtherCatalog extends Catalog {
    public int $calls = 0;
    public function items(): array { ++$this->calls; return [42]; }
}
function throughGetter($obj, $i) { return $obj->items()[$i]; }
$catalog = new Catalog([1, 2]);
$total = 0;
for ($i = 0; $i < 400; ++$i) $total += throughGetter($catalog, $i & 1);
$other = new OtherCatalog([]);
var_dump($total, throughGetter($other, 0), $other->calls);
$catalog->values = 'bad';
try { throughGetter($catalog, 0); } catch (TypeError $e) { echo "type error\n"; }
