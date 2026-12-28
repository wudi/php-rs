<?php
#[AllowDynamicProperties]
class CaptureOwner {
    public $declared;

    function bind(object $other): Closure {
        return fn() => [$this, $other];
    }
}

// Exercise each property order with a bound receiver and a captured edge.
// A live scan must keep both owners. The next scan releases the same ring.
function captureRing(bool $declared, bool $dynamic): void {
    $owner = new CaptureOwner;
    $other = new stdClass;
    $other->callback = $owner->bind($other);
    $owner->declared = $declared ? $other : 0;
    $owner->dynamic = $dynamic ? $other : 'scalar';
    $ids = [
        spl_object_id($owner) => 'owner',
        spl_object_id($other) => 'other',
        spl_object_id($other->callback) => 'closure',
    ];
    unset($other);
    var_dump(gc_collect_cycles());
    $peer = $declared ? $owner->declared : $owner->dynamic;
    var_dump(($peer->callback)()[0] === $owner);
    unset($peer);
    unset($owner);
    $before = gc_status();
    $n = gc_collect_cycles();
    $after = gc_status();
    var_dump($n, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], gc_collect_cycles());
    // No weak handles prevent batch retirement. Observe the release order.
    $next = [new stdClass, new stdClass, new stdClass];
    foreach ($next as $object) echo $ids[spl_object_id($object)], "\n";
}

gc_collect_cycles();
captureRing(false, true);
captureRing(true, false);
captureRing(true, true);

class ReleaseObserver {
    function __construct(public string $name, public $owner) {}
    function __destruct() {
        echo "drop $this->name ", gc_collect_cycles(), "\n";
    }
}

// Destructors force a fresh walk. Keep a hole between the buffered roots.
$owner = new CaptureOwner;
$owner->declared = new ReleaseObserver('declared', $owner);
$hole = new stdClass;
$hole->self = $hole;
$owner->dynamic = new ReleaseObserver('dynamic', $owner);
$owner->callback = $owner->bind($owner);
unset($hole->self, $hole, $owner);
var_dump(gc_collect_cycles(), gc_collect_cycles());

// Reuse the newest handle first, including after an intervening allocation.
$a = new stdClass;
$b = new stdClass;
$ids = [spl_object_id($a), spl_object_id($b)];
unset($a, $b);
$c = new stdClass;
var_dump(spl_object_id($c) === $ids[1]);
unset($c);
$d = new stdClass;
$e = new stdClass;
var_dump([spl_object_id($e), spl_object_id($d)] === $ids);
