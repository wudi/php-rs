<?php
// Equal lengths collide, and the inherited table is wider than the index.
interface MarkA {}
interface MarkB {}
interface MarkC {}
interface MarkD {}
interface MarkE {}
interface MarkF {}
interface MarkG {}
interface MarkH {}
interface Absent {}
class_alias(MarkH::class, 'MarkerAlias');

class BaseRow implements MarkA, MarkB, MarkC, MarkD, MarkE, MarkF, MarkG, MarkerAlias {
    public int $linked = 1;
    public int $separate = 2;
    public array $items = [['initial']];
    public string $label = 'row';
    public $payload;
    public object $peer;
    public int $missing;
}

class Row extends BaseRow implements IteratorAggregate, Countable {
    public function getIterator(): Traversable { yield from $this->items; }
    public function count(): int { return count($this->items); }
}
class LeafRow extends Row {}

$row = new LeafRow;
foreach (['MarkA', 'MarkG', 'mArKh', 'markerALIAS', 'Absent', 'BaseRow',
          'Row', 'LeafRow', 'Traversable', 'ArrayAccess'] as $type) {
    var_dump($row instanceof $type);
}
$row->peer = new stdClass;
$row->payload = fopen('php://memory', 'w+');
$row->label .= count($row);
$link =& $row->linked;
$temp =& $row->separate;
unset($temp);
$copy = clone $row;
++$copy->linked;
++$copy->separate;
$copy->items[0][] = 'changed';
$copy->items[] = ['added'];
var_dump($row->linked, $row->separate, $copy->separate, isset($copy->missing),
    $copy->payload === $row->payload, $copy->peer === $row->peer, $copy->label);
foreach ([$row, $copy, new LeafRow] as $item) {
    echo count($item), "\n";
    foreach ($item as $values) echo implode(',', $values), "\n";
}
unset($item, $row);
try {
    $link = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
unset($copy);
$link = [];
var_dump($link);

// A captured object's destructor runs before the closure handle can be reused.
class Captured {
    public static int $reserved;
    public function __destruct() {
        $probe = new stdClass;
        var_dump(spl_object_id($probe) !== self::$reserved);
    }
}
function capture(Captured $child): Closure {
    return static fn() => $child;
}
gc_collect_cycles();
for ($weak = 0; $weak < 2; ++$weak) {
    $closure = capture(new Captured);
    Captured::$reserved = spl_object_id($closure);
    $observer = $weak ? WeakReference::create($closure) : null;
    $alias = $closure;
    unset($alias, $closure);
    $next = new stdClass;
    var_dump(spl_object_id($next) === Captured::$reserved, $observer?->get());
    unset($next, $observer);
    var_dump(gc_status()['roots'], gc_collect_cycles());
}
