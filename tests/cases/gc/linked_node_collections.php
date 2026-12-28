<?php
class TreeLink {
    public $parent, $first, $last, $prev, $next;
    public string $text = '';
    public array $data = [];
}

function tree(bool $mixed): TreeLink {
    $root = new TreeLink;
    for ($i = 0; $i < 5; ++$i) {
        $child = new TreeLink;
        $child->text = "child $i";
        $child->parent = $root;
        $child->prev = $root->last;
        if ($child->prev) {
            $child->prev->next = $child;
        } else {
            $root->first = $child;
        }
        $root->last = $child;
    }
    if ($mixed) {
        $root->data = [$root->first, $root->last, $root->first];
        $root->last->data = $root->data;
    }
    return $root;
}

function checkTree(bool $mixed) {
    $live = tree($mixed);
    $dead = tree($mixed);
    $watch = WeakReference::create($dead->last->prev);
    $dead->last->next = $live->first;
    unset($dead);
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $watch->get(),
        $live->last->prev->text, $live->first->next->parent === $live);
    unset($live, $watch);
    var_dump(gc_collect_cycles(), gc_collect_cycles(), gc_status()['roots']);
}
checkTree(false);
checkTree(true);
checkTree(false);

// Scalar map entries add no collectable edge. The next graph uses the
// same map but its value now keeps a path back to the weak key.
$map = new WeakMap;
function weakTree(WeakMap $map, bool $conditional): void {
    $root = tree(true);
    $key = $root->last;
    $map[$key] = $conditional ? [$root] : 123;
    $watch = WeakReference::create($key);
    unset($key);
    var_dump(gc_collect_cycles(), count($map), $watch->get() === $root->last);
    unset($root);
    $n = gc_collect_cycles();
    var_dump($n, count($map), $watch->get(), gc_collect_cycles());
}
weakTree($map, false);
weakTree($map, true);
weakTree($map, false);
