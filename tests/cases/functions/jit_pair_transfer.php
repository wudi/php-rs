<?php
declare(strict_types=1);

class Item {
    public function __construct(public string $value) {}
    public function read(): string { return $this->value; }
}
class OtherItem extends Item {
    public function read(): string { return strtoupper($this->value); }
}
class FailingItem extends Item {
    public function read(): string { throw new Exception($this->value); }
}
function collect($items) {
    static $calls = 0;
    ++$calls;
    $out = [];
    foreach ($items as $key => $item) {
        $out[$key] = $item->read();
    }
    return $out;
}
function overwrite($items, &$key, &$item) {
    foreach ($items as $key => $item) {}
}
$first = new Item('a');
$other = new OtherItem('b');
$rows = [$first, $other, $first];
$cursor = new ArrayIterator($rows);
for ($i = 0; $i < 150; ++$i) {
    $a = collect($rows);
    $b = collect($cursor);
    overwrite($cursor, $key, $item);
}
var_dump($a, $b, $key, $item === $first);
$copy = $rows;
unset($rows[1]);
var_dump(collect($rows), collect($copy));
$alias = $other;
$rows[-1] =& $alias;
$rows['03'] = $first;
$rows['3'] = $other;
$rows[str_repeat('x', 32)] = $first;
$cursor = new ArrayIterator($rows);
var_dump(collect($rows), collect($cursor), $cursor->valid());
$alias = new FailingItem('stop');
try { collect($cursor); }
catch (Exception $e) { echo $e->getMessage(), " ", $cursor->key(), "\n"; }
$alias = $first;
var_dump(collect($cursor), collect([]), collect(new ArrayIterator([])));
$weak = WeakReference::create($first);
unset($copy, $first, $item, $rows, $cursor, $alias, $e);
gc_collect_cycles();
var_dump($weak->get());
