<?php
class SnapshotNode {
    public int $number;
    public array $items = [];
    public array $view {
        get => $this->items;
        set { $this->items = $value; }
    }
}

class SnapshotWitness {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "release $this->label\n";
    }
}

// Duplicate edges count separately, even when the final array has enough
// of them to make the collector abandon its saved traversal mid-node.
function collectRing(int $width, bool $keep): void {
    $a = new SnapshotNode;
    $b = new SnapshotNode;
    $a->items = [$b, $b];
    $b->items = array_fill(0, $width, $a);
    $watch = WeakReference::create($b);
    $pin = $keep ? $a : null;
    unset($a, $b);
    $before = gc_status();
    $n = gc_collect_cycles();
    $after = gc_status();
    var_dump($n, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $watch->get() !== null);
    unset($pin);
    var_dump(gc_collect_cycles(), $watch->get());
}

gc_collect_cycles();
foreach ([2, 64, 3] as $width) {
    collectRing($width, false);
    collectRing($width, true);
}

// Separate full bucket groups and a partial tail after a hole. Unwind a
// frame whose leading scalars precede shared arrays and a typed alias.
function separateAndThrow(int $i, bool $ok, string $empty, SnapshotNode $node): void {
    $copy = clone $node;
    $copy->items["key\0$i"] = new SnapshotWitness('replacement');
    $copy->items['nested'][] = $i;
    $copy->items[9] = 'changed';
    $alias =& $copy->number;
    ++$alias;
    var_dump(count($copy->view['nested']), $node->view[9], $alias);
    throw new Exception('unwind');
}

$node = new SnapshotNode;
$n = 4;
$node->number =& $n;
$child = new SnapshotWitness('original');
$node->view = ['start' => $child, 'gap' => null, 9 => 'old', "key\0$n" => $child,
    'nested' => [$child], '01' => str_repeat('ab', 10), 'tail' => $child];
unset($node->items['gap'], $child);
try {
    separateAndThrow($n, true, '', $node);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump($n, count($node->view['nested']), $node->view["key\0" . 4] === $node->items['tail']);
try {
    $n = [];
} catch (TypeError $e) {
    echo "typed\n";
}

// A WeakMap value owns the key through a cycle. Retirement removes the
// last declaration constraining the external reference.
$map = new WeakMap;
$watch = WeakReference::create($node);
$map[$node] = [$node, $node, new SnapshotWitness('map')];
// First scan the live key, then drop its last external owner. The next
// collection must rediscover the cycle through the surviving map.
var_dump(gc_collect_cycles(), count($map), $watch->get() === $node);
unset($node);
var_dump(gc_collect_cycles(), count($map), $watch->get());
$n = [];
var_dump($n);
