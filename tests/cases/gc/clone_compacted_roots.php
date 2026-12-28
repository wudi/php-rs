<?php
class NullSlots {
    public $left, $middle, $right;
}
class TypedSlots {
    public int $left, $middle, $right;
}
enum Marker { case Initial; }
class RecordSlots extends TypedSlots {
    public string $label = 'seed';
    public array $items = [['seed']];
    public Marker $marker = Marker::Initial;
    public $resource;
}

// Both uniform tables and the inherited mixed table use heap slots.
var_dump((array) new NullSlots, (array) new TypedSlots);
$a = new RecordSlots;
$a->left = 1;
$sole =& $a->left;
unset($sole);
$a->right = 4;
$shared =& $a->right;
$a->label = str_repeat('value', 8);
$a->resource = fopen('php://memory', 'w+');
$b = clone $a;
$b->left++;
$b->right++;
$b->label[0] = 'V';
$b->items[0][] = 'copy';
var_dump($a->left, $b->left, isset($b->middle), $shared, $a->label[0],
    $a->items, $b->items, $a->marker === $b->marker, $a->resource === $b->resource);
unset($a);
try {
    $shared = [];
} catch (TypeError $e) {
    echo "clone owns type\n";
}
var_dump(is_resource($b->resource));
unset($b);
$shared = [];
var_dump($shared, (new RecordSlots)->items);

// The same copy rules apply to inline property tables.
class SingleSlot {
    public int $value = 8;
}
class PairSlots extends SingleSlot {
    public Marker $marker = Marker::Initial;
}
foreach ([new SingleSlot, new PairSlots] as $original) {
    $alias =& $original->value;
    $linked = clone $original;
    $linked->value++;
    var_dump($alias);
    unset($linked, $alias);
    $separate = clone $original;
    $separate->value++;
    var_dump($original->value, $separate->value);
}
unset($original, $separate);

class FinalSlots extends NullSlots {
    function __destruct() { echo "drop $this->left\n"; }
}

// In buffer order the roots are live, hole, cycle 2, cycle 3.
// The hole takes 3 first. Removing the live root then moves 2 to the front.
function compactCycles(bool $finalize, bool $mixed): void {
    gc_collect_cycles();
    $pool = [];
    for ($i = 0; $i < 4; ++$i) {
        $node = $finalize ? new FinalSlots : new NullSlots;
        $ids[spl_object_id($node)] = $i;
        $node->left = $i;
        if ($i !== 1) {
            $node->middle = $mixed ? [$node] : $node;
        }
        $pool[] = $node;
        unset($node);
    }
    unset($pool[1], $pool[2], $pool[3]);
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
    if (!$finalize) {
        // Handles return in reverse release order, including the plain pass.
        $one = new NullSlots;
        $two = new NullSlots;
        var_dump($ids[spl_object_id($one)], $ids[spl_object_id($two)]);
    }
    unset($pool);
    var_dump(gc_collect_cycles());
}
compactCycles(false, false);
compactCycles(false, true);
compactCycles(true, false);
compactCycles(true, true);

// A map keeps conditional edges in the ordered scan. Release its key
// and a cloned value together after checking the live case.
$map = new WeakMap;
$key = new NullSlots;
$peer = clone $key;
$peer->left = $key;
$key->middle = $peer;
$watch = WeakReference::create($key);
$map[$key] = [$peer, $key];
unset($peer);
var_dump(gc_collect_cycles(), $map[$key][0] === $key->middle);
unset($key);
var_dump(gc_collect_cycles(), gc_status()['roots'], $watch->get(), count($map));
