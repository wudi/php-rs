<?php
// Each node in the ring can have a second edge to any node, or none.
// Consecutive calls also exercise reuse of holes in the root buffer.
class SharedCycleNode {
    public $next;
    public $extra;
}
function cycleHandles($a, $b, $c) {
    $nodes = [new SharedCycleNode, new SharedCycleNode, new SharedCycleNode];
    $ids = [
        spl_object_id($nodes[0]) => 'a',
        spl_object_id($nodes[1]) => 'b',
        spl_object_id($nodes[2]) => 'c',
    ];
    for ($i = 0; $i < 3; ++$i) $nodes[$i]->next = $nodes[($i + 1) % 3];
    foreach ([$a, $b, $c] as $i => $to) {
        if ($to >= 0) $nodes[$i]->extra = $nodes[$to];
    }
    unset($nodes);
    echo "$a/$b/$c ", gc_collect_cycles(), " ";
    $more = [new SharedCycleNode, new SharedCycleNode, new SharedCycleNode];
    foreach ($more as $object) echo $ids[spl_object_id($object)] ?? '-';
    echo "\n";
}
for ($a = -1; $a < 3; ++$a) {
    for ($b = -1; $b < 3; ++$b) {
        for ($c = -1; $c < 3; ++$c) cycleHandles($a, $b, $c);
    }
}
