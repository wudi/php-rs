<?php
class GraphNode {
    public $next;
    public $other;
}
class GraphFinalizer extends GraphNode {
    public function __construct(private string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
        if ($this->name === 'keep') $GLOBALS['saved'] = $this->next;
    }
}
function makeCycle() {
    $a = new GraphNode;
    $b = new GraphNode;
    $c = new GraphNode;
    $a->next = $b;
    $a->other = $c;
    $b->next = $c;
    $c->next = $a;
    $c->other = $b;
    $ids = [spl_object_id($a) => 'a', spl_object_id($b) => 'b', spl_object_id($c) => 'c'];
    unset($a, $b, $c);
    echo gc_collect_cycles(), "\n";
    $keep = [];
    for ($i = 0; $i < 3; ++$i) {
        $keep[] = $node = new GraphNode;
        echo $ids[spl_object_id($node)] ?? '-', "\n";
    }
}
makeCycle();
$map = new WeakMap;
$other = new WeakMap;
$live = new GraphNode;
$dead = new GraphNode;
$dead->next = $dead;
$map[$live] = $dead;
$other[$dead] = [$live, $dead];
$weak = WeakReference::create($dead);
unset($dead);
gc_collect_cycles();
var_dump($weak->get() !== null, count($map), count($other));
unset($live);
gc_collect_cycles();
var_dump($weak->get() === null, count($map), count($other));
unset($map, $other);

$owner = new GraphFinalizer('keep');
$owner->next = $child = new GraphNode;
$child->next = $owner;
$observer = WeakReference::create($child);
$second = new GraphFinalizer('discard');
$second->next = $second;
$plain = new GraphNode;
$array = [$plain];
$plain->next =& $array;
unset($owner, $child, $second, $plain, $array);
gc_collect_cycles();
var_dump($observer->get() === $saved);
unset($saved);
gc_collect_cycles();
var_dump($observer->get() === null);
