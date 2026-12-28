<?php
// A live map and iterator coexist with a separate, ordinary garbage graph.
class WhiteNode {
    public $next;
    public $children;
}
function collectRing() {
    $a = new WhiteNode;
    $b = new WhiteNode;
    $c = new WhiteNode;
    $a->next = $b;
    $b->next = $c;
    $c->next = $a;
    $edges = [$c, $b, $c];
    $a->children =& $edges;
    $b->children =& $edges;
    $ids = [spl_object_id($a) => 'a', spl_object_id($b) => 'b', spl_object_id($c) => 'c'];
    // First scan while the ring is reachable. Dropping the last external
    // owner gives the release walk a single, deterministic starting point.
    unset($b, $c, $edges);
    var_dump(gc_collect_cycles());
    unset($a);
    $before = gc_status();
    $n = gc_collect_cycles();
    $after = gc_status();
    echo $n, ' ', $after['runs'] - $before['runs'], ' ',
        $after['collected'] - $before['collected'], "\n";
    $fresh = [];
    for ($i = 0; $i < 3; ++$i) {
        $fresh[] = $item = new WhiteNode;
        echo $ids[spl_object_id($item)] ?? '-';
    }
    echo "\n";
}
$map = new WeakMap;
$key = new WhiteNode;
$iter = new ArrayIterator([$key]);
$map[$key] = $iter;
for ($pass = 0; $pass < 3; ++$pass) {
    collectRing();
    var_dump($map[$key]->current() === $key);
}

// A key inside the white graph instead needs ephemeron processing.
$weak = WeakReference::create($key);
$mapCopy = clone $map;
unset($key, $iter);
gc_collect_cycles();
var_dump($weak->get(), count($map), count($mapCopy));

class CycleFinalizer extends WhiteNode {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "drop $this->label\n";
        if ($this->label === 'save') {
            $GLOBALS['saved'] = $this->next;
            $this->children = [];
        }
    }
}
foreach (['save', 'discard'] as $label) {
    $obj = new CycleFinalizer($label);
    $obj->next = new WhiteNode;
    $obj->next->next = $obj;
    $obj->children = [$obj, $obj->next];
    $watch[] = WeakReference::create($obj);
    unset($obj);
}
gc_collect_cycles();
var_dump($saved->next === $watch[0]->get(), $watch[1]->get());
unset($saved);
gc_collect_cycles();
var_dump($watch[0]->get());
