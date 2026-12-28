<?php
// Repeat with ?kind=empty, string and array on a warm server. The class
// declaration stays fixed while the request constant changes owners.
define('INITIAL_VALUE', match ($_GET['kind'] ?? 'empty') {
    'string' => str_repeat('ab', 12),
    'array' => ['first'],
    default => '',
});
class DefaultFields {
    public string $prefix = '';
    public string $separator = '/';
    public int $depth = 0;
    public bool $active = false;
    public ?int $offset;
    public $value = INITIAL_VALUE;
}
class WithList extends DefaultFields {
    public array $list = [];
}

$a = new DefaultFields;
$b = new DefaultFields;
$a->prefix .= 'one';
$a->separator[0] = ':';
$a->value[0] = 'X';
$depth =& $a->depth;
$copy = clone $a;
unset($a);
try {
    $depth = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
var_dump($copy->prefix, $copy->separator, $copy->value, (array) $b);
unset($copy);
$depth = [];
var_dump($depth, (new DefaultFields)->value);

class NestedFinalizer {
    public function __destruct() {
        echo "nested\n";
    }
}
$owner = new WithList;
$owner->list[] = new NestedFinalizer;
$ids = [spl_object_id($owner) => 'parent', spl_object_id($owner->list[0]) => 'child'];
$watch = WeakReference::create($owner);
unset($owner);
$first = new WithList;
$second = new WithList;
var_dump($watch->get(), $first->list, $ids[spl_object_id($first)], $ids[spl_object_id($second)]);

// Clear all previous roots. The parent releases two fields holding the
// same child, then the final owner of a different object.
class LinkOwner {
    public $first, $second, $last;
}
$child = new DefaultFields;
$parent = new LinkOwner;
$parent->first = $parent->second = $child;
$parent->last = new NestedFinalizer;
gc_collect_cycles();
unset($parent);
var_dump(gc_status()['roots'], $child->separator, gc_collect_cycles());
unset($child);
