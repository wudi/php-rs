<?php
// Exercise reference-only collections, partially populated root buffers,
// and a single object kept alive by an array cycle.
function referenceRing($size, $withObject) {
    $head = [];
    $tail =& $head;
    for ($i = 1; $i < $size; ++$i) {
        $tail['next'] = [];
        $tail =& $tail['next'];
    }
    if ($withObject) {
        $node = new stdClass;
        $tail['node'] = $node;
        $node->head =& $head;
        return WeakReference::create($node);
    }
    $tail['next'] =& $head;
    return null;
}
gc_collect_cycles();
foreach ([1, 64, 3, 129, 2, 1] as $size) {
    foreach ([false, true] as $withObject) {
        $weak = referenceRing($size, $withObject);
        $n = gc_collect_cycles();
        var_dump($n, $weak?->get() === null, gc_collect_cycles());
    }
}
// Clear the roots contributed by the two completed foreach loops.
gc_collect_cycles();
gc_disable();
for ($round = 0; $round < 3; ++$round) {
    $active = [];
    for ($i = 0; $i < 150; ++$i) {
        $node = new stdClass;
        $active[] = $node;
        unset($node);
        if ($i % 3 === 1) unset($active[$i]);
    }
    for ($i = 0; $i < 50; ++$i) referenceRing(2, false);
    var_dump(gc_status()['roots'], gc_collect_cycles(), count($active));
    unset($active);
    var_dump(gc_collect_cycles());
}
gc_enable();
