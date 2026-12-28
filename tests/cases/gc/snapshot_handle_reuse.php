<?php
class SnapshotVertex {
    public $first, $second, $third;
}

function collectBranch(bool $mixed): void {
    // All three children of a are discovered together. The b -> c edge
    // must leave c pending while d is visited first from the stack.
    $a = new SnapshotVertex;
    $b = new SnapshotVertex;
    $c = new SnapshotVertex;
    $d = new SnapshotVertex;
    $e = new SnapshotVertex;
    $a->first = $b;
    $a->second = $c;
    $a->third = $d;
    $b->first = $c;
    $c->first = $d;
    $d->first = $a;
    $d->second = $c;
    $e->first = $e;
    if ($mixed) {
        $links = [$d, $b, $d, $c];
        $b->second =& $links;
        $c->second =& $links;
        unset($links);
    }
    $ids = [spl_object_id($a) => 'a', spl_object_id($b) => 'b',
        spl_object_id($c) => 'c', spl_object_id($d) => 'd', spl_object_id($e) => 'e'];
    unset($b, $c, $d);
    var_dump(gc_collect_cycles());
    // Leave two older free handles behind the batch.
    $x = new SnapshotVertex;
    $y = new SnapshotVertex;
    $ids[spl_object_id($x)] = 'x';
    $ids[spl_object_id($y)] = 'y';
    unset($x, $y, $a, $e);
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
    $pool = [];
    for ($i = 0; $i < 7; ++$i) {
        $pool[] = $item = new SnapshotVertex;
        echo $ids[spl_object_id($item)] ?? '-';
    }
    echo "\n";
}
collectBranch(false);
collectBranch(true);

// This map remains registered, but none of the garbage objects are keys.
$map = new WeakMap;
$key = new SnapshotVertex;
$map[$key] = 42;
collectBranch(false);
collectBranch(true);
var_dump(count($map), $map[$key]);

// A conditional edge needs the ordered scan and key cleanup.
$key->first = $key;
$map[$key] = [$key];
$weak = WeakReference::create($key);
unset($key);
var_dump(gc_collect_cycles(), count($map), $weak->get(), gc_collect_cycles());
