<?php
class Branch {
    public $left, $right, $other;
    public string $label = 'branch';
    public array $items = [];
}

function reuseHandles(int $count) {
    $live = [];
    for ($i = 0; $i < $count; ++$i) {
        $live[] = $object = new stdClass;
        echo spl_object_id($object), ' ';
    }
    echo "\n";
}

// Postorder release prepares the reverse order for allocation. The same
// child changes from shared to final between the two right-hand slots.
$tree = new Branch;
$tree->left = new Branch;
$tree->left->left = new stdClass;
$tree->left->right = new stdClass;
$tree->right = $tree->other = new Branch;
$tree->right->left = new stdClass;
$tree->right->label = str_repeat('x', 32);
$tree->right->items[] = 42;
$shared = $tree->left->other = new stdClass;
gc_collect_cycles();
unset($tree);
reuseHandles(6);
var_dump(spl_object_id($shared), gc_status()['roots']);
unset($shared);

// Cross the bounded walk several times, with both inline and heap slots.
class Link {
    public $next, $sibling;
}
$chain = new Link;
for ($i = 0; $i < 32; ++$i) {
    $parent = new Link;
    $parent->next = $chain;
    $parent->sibling = new stdClass;
    $chain = $parent;
}
unset($parent, $chain);
reuseHandles(65);

class NestedWitness {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo $this->name, ' ', spl_object_id($this), ' ', spl_object_id(new stdClass), "\n";
    }
}
$tree = new Branch;
$tree->left = new Link;
$tree->left->next = new Branch;
$tree->left->next->left = new stdClass;
$tree->left->next->right = new NestedWitness('nested');
unset($tree);
reuseHandles(5);

$map = new WeakMap;
$tree = new Branch;
$tree->left = new Link;
$tree->left->next = new Branch;
$weak = WeakReference::create($tree->left->next);
$map[$tree->left->next] = new NestedWitness('map');
unset($tree);
var_dump($weak->get(), count($map));
reuseHandles(4);

class TypedLeaf {
    public $first;
    public int $number;
}
$tree = new Branch;
$tree->left = new Link;
$tree->left->next = new TypedLeaf;
$tree->left->next->first = new stdClass;
$value = 10;
$tree->left->next->number =& $value;
$copy = clone $tree->left->next;
unset($tree);
try {
    $value = [];
} catch (TypeError $e) {
    echo "clone still typed\n";
}
$tree = new Link;
$tree->next = $copy;
unset($copy, $tree);
$value = 'released';
var_dump($value);
