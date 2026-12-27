<?php
// The second occurrence can be the final owner. Finish its subtree before
// the parent's next bucket, even after a hole and a COW separation.
final class DropMarker {
    public function __construct(private string $name) {}
    public function __destruct() { echo $this->name, "\n"; }
}

foreach ([false, true] as $hash) {
    $child = ['left' => [new DropMarker('left')], 'right' => [[new DropMarker('right')]]];
    $parent = [new DropMarker('first'), $child, 42, new DropMarker('middle'), $child];
    unset($parent[2]);
    $parent[$hash ? "tail\0key" : 5] = new DropMarker('last');
    $copy = $parent;
    $copy[1]['left'][] = 'detached';
    var_dump(count($parent[1]['left']), count($copy[1]['left']), isset($parent[2]));
    unset($copy, $child, $parent);
    echo "finished\n";
}

// A live reference into a detached branch outlasts the other buckets.
$tree = [['held' => new DropMarker('held')], [new DropMarker('sibling')]];
$alias =& $tree[0]['held'];
$weak = WeakReference::create($alias);
unset($tree);
var_dump($weak->get() === $alias);
unset($alias);
var_dump($weak->get());

$cycle = new stdClass();
$cycle->branch = ['back' => [[$cycle]]];
$weak = WeakReference::create($cycle);
unset($cycle);
gc_collect_cycles();
var_dump($weak->get());
