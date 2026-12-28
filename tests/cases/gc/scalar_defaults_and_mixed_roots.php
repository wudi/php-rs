<?php
// Serve this file repeatedly with ?kind=int, ?kind=array and ?kind=string
// to change the evaluated default without changing the cached declaration.
define('SLOT_VALUE', match ($_GET['kind'] ?? 'int') {
    'array' => ['original'],
    'string' => str_repeat('abc', 6),
    default => 17,
});
class ScalarBase {
    public int $uninitialized;
    public $empty;
    public bool $enabled = false;
    public int $depth = 0;
    public float $ratio = 5 / 2;
}
class ScalarRecord extends ScalarBase {
    public $value = SLOT_VALUE;
}

$a = new ScalarRecord;
$b = new ScalarRecord;
$a->uninitialized = 3;
$a->depth++;
if (is_array($a->value)) {
    $a->value[] = 'extra';
} elseif (is_string($a->value)) {
    $a->value[0] = 'X';
} else {
    $a->value++;
}
var_dump((array) $b, $a->value, (new ScalarRecord)->value);
$depth =& $a->depth;
$copy = clone $a;
unset($a);
try {
    $depth = [];
} catch (TypeError $e) {
    echo "typed clone\n";
}
unset($copy, $b);
$depth = [];
var_dump($depth);

// Reuse both cached handles and spilled ones after a non-final release.
$objects = [];
for ($i = 0; $i < 6; ++$i) {
    $entry = new ScalarRecord;
    $ids[spl_object_id($entry)] = $i;
    $objects[] = $entry;
    unset($entry);
}
$weak = WeakReference::create($objects[2]);
unset($objects[3], $objects[2], $objects[5], $objects[0]);
var_dump($weak->get());
for ($i = 0; $i < 4; ++$i) {
    $entry = new ScalarRecord;
    echo $ids[spl_object_id($entry)], "\n";
    $objects[] = $entry;
    unset($entry);
}
unset($objects, $weak);

// Releasing a closure queues its last capture's destructor. The closure
// handle stays reserved until that destructor has released its own handle.
class Captured {
    function __destruct() { echo "captured\n"; }
}
$child = new Captured;
$callback = static fn() => $child;
$ids = [spl_object_id($child) => 'child', spl_object_id($callback) => 'callback'];
$other = $callback;
unset($other, $child, $callback);
$x = new stdClass;
$y = new stdClass;
var_dump($ids[spl_object_id($x)], $ids[spl_object_id($y)]);
unset($x, $y);

// Both objects point to the same array, which visits the second object twice.
// Keep one graph alive across the first scan and a weak key in the other.
class MixedRoot extends ScalarBase {
    public $next = null;
    public $links;
}
gc_collect_cycles();
$map = new WeakMap;
foreach ([false, true] as $keep) {
    $a = new MixedRoot;
    $b = new MixedRoot;
    $a->next = $b;
    $b->next = $a;
    $a->links = [$a, $b, $b];
    $b->links = $a->links;
    if ($keep) {
        $live = $a;
    } else {
        $map[$b] = [$a];
        $watch = WeakReference::create($b);
    }
    unset($a, $b);
}
$before = gc_status();
$count = gc_collect_cycles();
$after = gc_status();
var_dump($count, $after['collected'] - $before['collected'], $after['roots'],
    $watch->get(), count($map), $live->links[2] === $live->next);
unset($live, $map);
var_dump(gc_collect_cycles(), gc_collect_cycles());
