<?php
class GraphRecord {
    public ?self $next = null;
    public array $items = ['base'];
    public int $local = 3;
    public string $label = 'base' {
        get => strtoupper($this->label);
        set { $this->label = trim($value); }
    }
    public int $shared = 4;
}

// Cloning separates a sole reference and retains the other typed alias.
// Repeated edges to a live node must survive the first mixed graph scan.
$a = new GraphRecord;
$local =& $a->local;
unset($local);
$number =& $a->shared;
$b = clone $a;
$b->local++;
$b->shared++;
$b->label = ' copy ';
$b->items[] = $a;
$a->next = $b;
$b->next = $a;
var_dump($a->label, $b->label, $a->local, $b->local, $number, $a->items);
$a->items[] = $b;
$weak = WeakReference::create($b);
$map = new WeakMap;
$map[$b] = [$a, $b];
unset($b);
gc_collect_cycles();
var_dump($weak->get() === $a->next, $map[$a->next][0] === $a);
unset($a->shared);
try {
    $number = [];
} catch (TypeError $e) {
    echo "clone owns type\n";
}
unset($a);
$before = gc_status();
$count = gc_collect_cycles();
$after = gc_status();
var_dump($count, $after['collected'] - $before['collected'],
    $after['runs'] - $before['runs'], $after['roots'], $weak->get(), count($map));
$number = 'free';
var_dump($number, (new GraphRecord)->items);

class DropNode {
    public $edges;
    function __construct(public string $name) {}
    function __destruct() {
        echo "drop $this->name ", gc_collect_cycles(), "\n";
    }
}

// Cross the snapshot budget with duplicate edges. Destructors see the
// original graph and a subsequent pass releases the remaining cycle.
$x = new DropNode('one');
$y = new DropNode('two');
$x->edges = array_fill(0, 32, $y);
$y->edges = [$x, $x];
$watch = WeakReference::create($x);
unset($x, $y);
var_dump(gc_collect_cycles(), $watch->get(), gc_collect_cycles());

// Exercise consecutive releases, interleaved reuse and a deeper free list.
$pool = [];
for ($i = 0; $i < 6; ++$i) {
    $pool[] = new GraphRecord;
    $ids[] = spl_object_id($pool[$i]);
}
foreach ([2, 5, 1, 4] as $i) unset($pool[$i]);
$tmp = new GraphRecord;
var_dump(spl_object_id($tmp) === $ids[4]);
unset($tmp);
foreach ([4, 1, 5, 2] as $i) {
    $pool[$i] = new GraphRecord;
    var_dump(spl_object_id($pool[$i]) === $ids[$i]);
}

// A backing array is the iterator's strong edge. A live iterator keeps its
// contents reachable, and a second pass can collect the entire ring.
$node = new stdClass;
$iterator = new ArrayIterator([$node, $node]);
$node->owner = $iterator;
unset($node);
var_dump(gc_collect_cycles(), $iterator[0]->owner === $iterator);
unset($iterator);
var_dump(gc_collect_cycles(), gc_collect_cycles());
