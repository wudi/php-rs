<?php
class Entry {
    public string $prefix = '';
    public string $label = 'abc';
    public $value = null;
    public int $count = 0;
    public bool $active = false;
    public float $weight = 1.5;
    public int $depth;
    public $parent, $first, $last, $prev, $next;
}

for ($i = 0; $i < 64; ++$i) {
    $original = new Entry;
    $copy = clone $original;
    $copy->prefix .= 'x';
    $copy->label[1] = 'B';
    $copy->count++;
    $copy->depth = $i;
    if ($original->prefix !== '' || $original->label !== 'abc' || $original->value !== null
        || $original->count !== 0 || $original->active || $original->weight !== 1.5
        || isset($original->depth)) {
        echo "changed default at $i\n";
    }
}
var_dump($copy->prefix, $copy->label, $copy->count, $copy->depth);
unset($original, $copy);

function branch(int $depth): Entry {
    $root = $parent = new Entry;
    for ($i = 1; $i <= $depth; ++$i) {
        $left = $parent->first = new Entry;
        $right = $parent->last = new Entry;
        $left->parent = $right->parent = $parent;
        $left->next = $right;
        $right->prev = $left;
        $left->depth = $right->depth = $i;
        $parent = $left;
    }
    // Two slots own the same leaf, which points back to the root.
    $parent->first = $parent->last = new Entry;
    $parent->first->parent = $root;
    return $root;
}

function collectEntries(): void {
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    echo $count, '/', $after['collected'] - $before['collected'],
        ' runs ', $after['runs'] - $before['runs'],
        ' roots ', $before['roots'], ' -> ', $after['roots'], "\n";
}

$live = branch(96);
$dead = branch(128);
$keep = $live->first->next;
$watch = WeakReference::create($keep);
$dead->last->first = $keep;
$rootId = spl_object_id($dead);
$freeTime = gc_status()['free_time'];
collectEntries();
var_dump(gc_status()['free_time'] === $freeTime);
unset($live, $dead);
collectEntries();
$fresh = new Entry;
var_dump(spl_object_id($fresh) - $rootId, $watch->get() === $keep,
    $keep->prev === $keep->parent->first, $keep->prev->first->depth);
// Start the next walk from the last external release alone.
var_dump(gc_collect_cycles());
unset($fresh, $keep);
collectEntries();
var_dump($watch->get());

class FinalEntry extends Entry {
    public function __destruct() {
        echo "drop $this->depth nested ", gc_collect_cycles(), "\n";
    }
}
$a = new FinalEntry;
$b = new FinalEntry;
$a->depth = 1;
$b->depth = 2;
$a->first = branch(16);
$a->last = $b;
$b->parent = $a;
$a->first->parent = $a;
$leaf = WeakReference::create($a->first->last);
unset($a, $b);
collectEntries();
var_dump($leaf->get() === null);
collectEntries();
