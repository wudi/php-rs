<?php
declare(strict_types=1);

interface Marker {}
class BaseRecord {
    public function __construct(public int $number) {}
    public function describe(): string { return static::class . '/' . $this->number; }
}
class Record extends BaseRecord {
    public mixed $link = null;
    public function __construct(int $n) { parent::__construct($n); }
    public function describe(): string { return parent::describe(); }
}
class TaggedRecord extends Record implements Marker {}
class SpecialRecord extends TaggedRecord {}
class OtherRecord extends Record {}
function flags($item): int {
    return ($item instanceof Marker ? 1 : 0) + ($item instanceof Record ? 2 : 0);
}
function readRecord(Record $item): string { return $item->describe(); }

// Alternate successful and failed type checks, then introduce new classes
// after the compiled guards have seen the initial hierarchy.
$items = [new TaggedRecord(1), new OtherRecord(2), new SpecialRecord(3)];
for ($i = 0; $i < 250; ++$i) {
    $item = $items[$i % 3];
    $result = [flags($item), readRecord($item)];
}
var_dump($result);
$items[] = new stdClass;
$items[] = new class implements Marker {};
for ($i = 0; $i < 32; ++$i) {
    $parent = $i % 3 ? 'Record' : 'BaseRecord';
    $interface = $i % 2 ? ' implements Marker' : '';
    eval("class Variant$i extends $parent$interface {}");
    $class = "Variant$i";
    $items[] = new $class($i);
}
for ($i = 0; $i < 10; ++$i) {
    $pattern = '';
    foreach ($items as $item) $pattern .= flags($item);
    $items = array_reverse($items);
}
echo $pattern, "\n";
foreach ([$items[0], $items[1], $items[2], $items[3], $items[6]] as $item) {
    try { echo readRecord($item), "\n"; }
    catch (TypeError $e) { echo $e::class, "\n"; }
}

// A cached class cannot stand in for a live GC root after collection.
$object = new SpecialRecord(41);
$object->link = $object;
$alias =& $object->number;
$weak = WeakReference::create($object);
echo readRecord($object), "\n";
gc_collect_cycles();
++$alias;
echo readRecord($object), "\n";
unset($object);
gc_collect_cycles();
var_dump($weak->get(), $alias);
