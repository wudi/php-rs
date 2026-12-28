<?php
#[AllowDynamicProperties]
class ScanOwner {
    public string $tag = 'source';
    public array $items = [];
    public int $number;
    public ?self $peer = null;
    public int $value {
        get => $this->number;
        set { $this->number = $value; }
    }

    public function __clone() {
        $this->tag = 'copy';
        ++$this->value;
    }
}

class ReleaseLog {
    function __construct(public string $label) {}
    function __destruct() { echo "release $this->label\n"; }
}

// Interleave ordinary cycles with a live native iterator and a live map.
// The last ring has an external owner reachable only through the map value.
function ring() {
    $a = new ScanOwner;
    $b = new ScanOwner;
    $a->peer = $b;
    $b->items = [$a, $a, $b];
    return $a;
}
function collectBatch() {
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
}

gc_collect_cycles();
$map = new WeakMap;
$early = ring();
$it = new ArrayIterator([ring()]);
$late = ring();
$key = new stdClass;
$map[$key] = ring();
$live = WeakReference::create($map[$key]);
unset($early, $late);
collectBatch();
var_dump($it->current()->peer->items[0] === $it->current(), $live->get() === $map[$key]);
unset($it, $key);
collectBatch();
var_dump($live->get(), count($map));

// Cloning initializes the ghost and shares its typed source. The dynamic
// table, declared slots and captured owners each have a last release.
$rc = new ReflectionClass(ScanOwner::class);
$n = 8;
$ghost = $rc->newLazyGhost(function ($owner) use (&$n) {
    echo "initialize\n";
    $owner->number =& $n;
    $owner->items = [new ReleaseLog('shared')];
});
$copy = clone $ghost;
$copy->extra = new ReleaseLog('dynamic');
$copy->items[] = new ReleaseLog('declared');
$watch = WeakReference::create($copy);
$map[$copy] = new ReleaseLog('map');
$keep = static fn() => $ghost;
var_dump($ghost->value, $copy->value, $copy->tag, count($ghost->items));
unset($ghost, $copy);
var_dump($watch->get(), count($map));
try {
    $n = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
$keep()->value = 11;
unset($keep);
var_dump($n);
$n = [];
var_dump($n);
