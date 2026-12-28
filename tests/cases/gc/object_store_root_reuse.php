<?php
class StoreNode {
    public $edge;
}
class StoreChild {
    public function __destruct() {
        echo "child ", spl_object_id($this), "\n";
    }
}

gc_collect_cycles();
$live = [];
for ($i = 0; $i < 5; ++$i) {
    $node = new StoreNode;
    $live[] = $node;
    unset($node);
}
echo gc_status()['roots'], "\n";
unset($live[3], $live[0], $live[2]);
echo gc_status()['roots'], "\n";
foreach (new ArrayIterator([1]) as $v) {
    $live[] = new StoreNode;
}
$live[] = new StoreNode;
foreach ($live as $node) echo spl_object_id($node), " ";
echo "\n";
unset($node, $live);
echo gc_status()['roots'], "\n";

$parent = new StoreNode;
$parent->edge = new StoreChild;
$alias = $parent;
unset($alias, $parent);
$first = new StoreNode;
$second = new StoreNode;
echo spl_object_id($first), " ", spl_object_id($second), "\n";
$first->edge = $second;
$second->edge = $first;
$ref = [];
$ref[] =& $ref;
unset($first, $second, $ref);
var_dump(gc_collect_cycles(), gc_status()['roots']);

$left = new StoreNode;
$right = new StoreNode;
$left->edge = $right;
$right->edge = $left;
unset($left, $right);
var_dump(gc_collect_cycles(), gc_status()['roots']);

$map = new WeakMap;
$key = new StoreNode;
$weak = WeakReference::create($key);
$map[$key] = new StoreNode;
$id = spl_object_id($key);
unset($key);
$replacement = new StoreNode;
var_dump($id === spl_object_id($replacement), $weak->get(), count($map));
