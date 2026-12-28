<?php
#[AllowDynamicProperties]
class ReachableNode {
    public int $number;
    public ?self $next = null;
    public array $edges = [];
    public int $reading {
        get => $this->number;
        set { $this->number = $value; }
    }

    public function __clone() {
        $this->reading++;
    }
}

// Only the external owner of a non-root child keeps the first ring alive.
// A separate white ring also points into it, with duplicate array edges.
function mixedRings() {
    $live = new ReachableNode;
    $live->next = $child = new ReachableNode;
    $child->edges = [$live, $live];
    $dead = new ReachableNode;
    $dead->next = $dead;
    $dead->edges = [$child, $child, $dead];
    $liveWatch = WeakReference::create($live);
    $deadWatch = WeakReference::create($dead);
    gc_collect_cycles();
    unset($live, $dead);
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots'],
        $deadWatch->get(), $liveWatch->get() === $child->edges[0]);
    unset($child);
    var_dump(gc_collect_cycles(), $liveWatch->get());
}
mixedRings();

// The object-only pass must also buffer the surviving child exactly once.
class PlainRing {
    public $cycle, $left, $right;
}
$survivor = new PlainRing;
$parent = new PlainRing;
$parent->cycle = $parent;
$parent->left = $parent->right = $survivor;
gc_collect_cycles();
unset($parent);
var_dump(gc_collect_cycles(), gc_status()['roots']);
unset($survivor);
var_dump(gc_status()['roots']);

class FinalNode extends ReachableNode {
    public string $label = 'original';
    public function __destruct() {
        echo $this->label, ' ', $this->reading, ' ', gc_collect_cycles(), "\n";
    }
}

$rc = new ReflectionClass(FinalNode::class);
$number = 5;
$ghost = $rc->newLazyGhost(function ($node) use (&$number) {
    echo "init\n";
    $node->number =& $number;
    $node->dynamic = ['source'];
});
$copy = clone $ghost;
$copy->label = 'copy';
$copy->dynamic[] = 'added';
$copy->next = $copy;
$ghost->edges = [$ghost];
$map = new WeakMap;
$map[$copy] = [$copy, $copy];
$watch = WeakReference::create($copy);
var_dump($ghost->dynamic, $copy->dynamic, $ghost->reading, $number);
unset($ghost);
gc_collect_cycles();
try {
    $number = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
$copy->reading = 9;
unset($copy);
gc_collect_cycles();
var_dump($watch->get(), count($map), $number);
$number = [];
var_dump($number);
