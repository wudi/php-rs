<?php
class TransferNode {
    public $next;
    public $edges;
}
class TransferFinalizer extends TransferNode {
    function __construct(public string $label) {}
    function __destruct() {
        echo "drop $this->label ", gc_collect_cycles(), "\n";
        if ($this->label === 'keep') $GLOBALS['saved'] = $this->next;
    }
}

// Establish a single buffered parent with a previously unbuffered child.
// The child is discovered before the array edge forces a mixed traversal.
function transferRing(bool $mixed) {
    $a = new TransferNode;
    $a->next = new TransferNode;
    $a->next->next = $a;
    if ($mixed) $a->edges = [$a, $a->next, $a];
    $watch = WeakReference::create($a->next);
    gc_collect_cycles();
    unset($a);
    $before = gc_status();
    $n = gc_collect_cycles();
    $after = gc_status();
    var_dump($n, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $watch->get(), gc_collect_cycles());
}
transferRing(true);
transferRing(false);
transferRing(true);

// A white destructor forces fallback after scanning. Leave holes between
// roots and revive one of the rings across the destructor rerun.
foreach (['first', 'keep', 'last'] as $label) {
    $gaps[] = $gap = new TransferNode;
    unset($gap);
    $node = new TransferFinalizer($label);
    $node->next = $node;
    $watches[] = WeakReference::create($node);
    unset($node);
}
unset($gaps);
var_dump(gc_collect_cycles(), $watches[0]->get(), $watches[1]->get() === $saved,
    $watches[2]->get());
unset($saved);
var_dump(gc_collect_cycles(), $watches[1]->get());

class CaptureSlots {
    public int $n;
    public array $items = [];
    public array $view {
        get => $this->items;
        set { $this->items = $value; }
    }
}
function captureSlots($owner, $text) {
    $alias = $owner;
    $copy = $owner->view;
    $copy['key'][] = $text;
    return static fn() => [$owner, $alias, $copy, '', 'A', 1, null];
}

// Dropping the closure releases captured objects and arrays. The cloned
// property keeps its type source until the last captured owner is gone.
$map = new WeakMap;
$source = new CaptureSlots;
$value = 7;
$source->n =& $value;
$source->view = ['key' => [new TransferFinalizer('capture')]];
$twin = clone $source;
$map[$twin] = new TransferFinalizer('weak');
$closure = captureSlots($twin, str_repeat('s', 9));
var_dump(count($closure()[2]['key']), count($source->view['key']));
unset($twin, $source);
try {
    $value = [];
} catch (TypeError $e) {
    echo "typed\n";
}
unset($closure);
$value = [];
var_dump(count($map), $value);
