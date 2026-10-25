<?php
// GC: cycles through the native SPL containers must be collected, so repeated
// rounds do not grow the heap. Absolute sizes differ from Zend, so the output
// reports the collected counts and whether the heap stays flat.
function storage() { $a = new SplObjectStorage(); $b = new SplObjectStorage(); $a->offsetSet($b); $b->offsetSet($a); return $a; }
function dllist() { $a = new SplDoublyLinkedList(); $b = new SplDoublyLinkedList(); $a->push($b); $b->push($a); return $a; }
function arrayobj() { $a = new ArrayObject(); $b = new ArrayObject(); $a['b'] = $b; $b['a'] = $a; return $a; }
function fixed() { $a = new SplFixedArray(1); $b = new SplFixedArray(1); $a[0] = $b; $b[0] = $a; return $a; }
function heap() { $a = new SplMaxHeap(); $b = new SplMaxHeap(); $a->insert($b); $b->insert($a); return $a; }

function run_round($f, $n) {
    for ($i = 0; $i < $n; $i++) {
        $x = $f();
        unset($x);
    }
    return gc_collect_cycles();
}

foreach (['storage', 'dllist', 'arrayobj', 'fixed', 'heap'] as $name) {
    run_round($name, 1);              // warm whatever allocates once
    run_round($name, 2000);           // and the buffers that only grow once
    gc_collect_cycles();
    $first = run_round($name, 200);
    $base = memory_get_usage();
    $second = run_round($name, 2000);
    $grew = memory_get_usage() - $base;
    echo "$name: collected $first + $second, ", $grew != 0 ? "grew $grew" : "stable", "\n";
}

// an object graph that mixes the containers still collects as one cycle
$a = new ArrayObject();
$s = new SplObjectStorage();
$d = new SplDoublyLinkedList();
$a['s'] = $s;
$s->offsetSet($d);
$d->push($a);
unset($a, $s, $d);
echo "mixed: ", gc_collect_cycles(), "\n";
