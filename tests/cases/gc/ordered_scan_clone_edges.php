<?php
class Branch {
    public ?self $next = null;
    public array $edges = [];
    public ?object $payload = null;
}

function makeBranch(): Branch {
    $a = new Branch;
    $b = clone $a;
    $a->next = $b;
    $b->edges = [$a, $a];
    return $a;
}

function sweep(): void {
    $before = gc_status();
    $collected = gc_collect_cycles();
    $after = gc_status();
    var_dump($collected, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
}

// Ordinary edges on either side of an opaque iterator trace. The last
// branch has a live incoming edge from a conditional map value.
gc_collect_cycles();
$first = makeBranch();
$iterator = new ArrayIterator([makeBranch()]);
$last = makeBranch();
$map = new WeakMap;
$key = new stdClass;
$map[$key] = [$last->next, $last->next];
$watch = WeakReference::create($last);
unset($first, $last);
sweep();
var_dump($iterator->current()->next->edges[0] === $iterator->current(),
    $watch->get()->next === $map[$key][0]);
unset($key, $iterator);
sweep();
var_dump(count($map), $watch->get());

class FinalBranch extends Branch {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        if ($this->name === 'original') {
            $GLOBALS['saved'] = $this->next;
            $this->edges = [];
        }
    }
}

// Destructor callbacks rewrite the graph. Revisit the surviving clone
// after resurrection, including its conditional edge back to the key.
$a = new FinalBranch('original');
$b = clone $a;
$b->name = 'copy';
$a->next = $b;
$b->next = $a;
$a->edges = [$b, $a];
$map[$b] = [$a, $b];
$watch = WeakReference::create($b);
unset($a, $b);
gc_collect_cycles();
var_dump($watch->get() === $saved, $saved->next->edges, count($map));
unset($saved);
gc_collect_cycles();
var_dump($watch->get(), count($map));
