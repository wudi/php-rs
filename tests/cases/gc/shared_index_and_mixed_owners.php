<?php
// Separate the same holey map several times without changing its keys.
// Mutate the original first, then change and grow the copies independently.
function separateIndexes(int $size): void {
    $source = [];
    for ($i = 0; $i < $size; ++$i) $source["k$i"] = $i;
    unset($source['k1']);
    $source["a\0b"] = 8;
    $source['01'] = 9;
    $source[1] = 10;
    $left = $right = $source;
    $left['k0'] = 'left';
    $right['k0'] = 'right';
    unset($source['k2'], $right[1]);
    $source['k1'] = -1;
    $right['k2'] = 'two';
    $right['k1'] = 'one';
    for ($i = 0; $i < 40; ++$i) $left["extra$i"] = $i;
    unset($left["a\0b"]);
    foreach ([$source, $left, $right] as $table) {
        var_dump(count($table), $table['k0'], $table['k1'] ?? null, $table['k2'] ?? null,
            $table["a\0b"] ?? null, $table['01'], $table[1] ?? null, array_key_last($table));
    }
}
foreach ([3, 11, 500, 1600] as $size) separateIndexes($size);

class IndexedOwner {
    public int $number;
    public array $data = [];
    public $next;
    public array $view {
        get => $this->data;
        set { $this->data = $value; }
    }
}
class IndexedFinalizer extends IndexedOwner {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name ", gc_collect_cycles(), "\n";
        if ($this->name === 'save') {
            $GLOBALS['saved'] = $this->next;
            unset($this->next->data['link']);
            $this->next->data['added'] = 17;
        }
    }
}

gc_collect_cycles();
$map = new WeakMap;
$original = new IndexedOwner;
$number = 11;
$original->number =& $number;
$original->view = ['x' => 0, 'gap' => 1, 'link' => null, 'tail' => str_repeat('w', 20)];
unset($original->data['gap']);
foreach (['save', 'discard'] as $label) {
    $owner = clone $original;
    $owner->data['x'] = $label;
    $owner->next = $final = new IndexedFinalizer($label);
    $final->next = $owner;
    $owner->data['link'] =& $owner->next;
    $map[$owner] = [$owner, $final];
    $watch[] = WeakReference::create($owner);
    unset($owner, $final);
}
// A separate mixed cycle must be released even while destructors rewrite
// their own edges. Count arrays and objects, excluding reference wrappers.
$ring = new IndexedOwner;
$edges = ['gap' => 0, 'loop' => $ring, 'leaf' => range(1, 32)];
unset($edges['gap']);
$ring->data =& $edges;
$ringWatch = WeakReference::create($ring);
unset($ring, $edges);
$before = gc_status();
$n = gc_collect_cycles();
$after = gc_status();
var_dump($n, $after['collected'] - $before['collected'], $after['runs'] - $before['runs'],
    $ringWatch->get() === null, $watch[0]->get() === $saved, $watch[1]->get() === null,
    count($map), array_keys($original->view), array_keys($saved->view));
unset($original);
try {
    $number = [];
} catch (TypeError $e) {
    echo "typed\n";
}
unset($saved);
var_dump(gc_collect_cycles(), $watch[0]->get() === null, count($map));
$number = 'free';
var_dump($number);
