<?php
class CollectionLink {
    public $next;
    public $values;
}
class CollectionFinalizer extends CollectionLink {
    public function __destruct() {
        global $replacement, $map, $snapshot, $shared;
        echo "finalize\n";
        var_dump(gc_collect_cycles());
        $shared[0] = 7;
        $replacement = new CollectionLink;
        $replacement->next = $replacement;
        $replacement->values =& $shared;
        $map[$replacement] = [$replacement, $snapshot];
        unset($this->next, $this->values);
    }
}

// The back edge and the array both lead to previously visited nodes.
function chain($length) {
    $head = $tail = new CollectionLink;
    for ($i = 1; $i < $length; ++$i) {
        $tail = $tail->next = new CollectionLink;
    }
    $tail->next = $head;
    $tail->values = [$head, $tail];
    return WeakReference::create($tail);
}
foreach ([1, 53, 1025] as $length) {
    $weak = chain($length);
    gc_collect_cycles();
    var_dump($weak->get() === null);
}

// Repeated edges each own a reference. Keep the graph live for one scan.
foreach ([1, 3, 256] as $copies) {
    $left = new CollectionLink;
    $right = new CollectionLink;
    $left->values = array_fill(0, $copies, $right);
    $right->next = $left;
    $watch = WeakReference::create($left);
    unset($left);
    gc_collect_cycles();
    var_dump($right->next === $watch->get(), count($right->next->values));
    unset($right);
    gc_collect_cycles();
    var_dump($watch->get() === null);
}

for ($i = 0; $i < 3; ++$i) {
    $map = new WeakMap;
    $snapshot = $shared = [$i];
    $a = new CollectionFinalizer;
    $a->next = $a;
    $a->values =& $shared;
    $weak = WeakReference::create($a);
    $ring = chain(20);
    $ref = [];
    $ref['self'] =& $ref;
    unset($ref, $a);
    gc_collect_cycles();
    var_dump($weak->get() === null, $ring->get() === null);
    var_dump($snapshot, $replacement->values, $map[$replacement][1]);
    $observer = WeakReference::create($replacement);
    unset($replacement);
    gc_collect_cycles();
    var_dump($observer->get() === null, count($map));
    unset($map, $shared);
}
