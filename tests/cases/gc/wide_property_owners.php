<?php
class WideWitness {
    function __construct(public string $label) {}
    function __destruct() { echo "drop $this->label\n"; }
}

#[AllowDynamicProperties]
class WideOwner {
    public string $name = 'original';
    public bool $enabled = true;
    public array $tags = ['base'];
    public ?int $optional = null;
    public float $ratio = 0.5;
    public int $single = 1;
    public string $label = '' {
        get => strtoupper($this->label);
        set { $this->label = trim($value); }
    }
    public int $missing;
    public readonly int $generation;
    public int $shared = 0;
    public WideWitness $first;
    public ?WideWitness $last = null;
    public ?self $peer = null;

    function __construct() { $this->generation = 1; }
    function __clone() { $this->generation = 2; }
}

// Use the same write expression for exact values, coercions and failures.
function put($owner, $name, $value) {
    try {
        return $owner->$name = $value;
    } catch (Throwable $e) {
        return $e::class;
    }
}

$a = new WideOwner;
$a->name = str_repeat('ab', 15);
$a->first = new WideWitness('first');
$a->last = new WideWitness('last');
$a->extra = new WideWitness('dynamic');
$single =& $a->single;
unset($single);
$number =& $a->shared;
$b = clone $a;
$b->tags[] = 'copy';
var_dump(put($b, 'ratio', 3), put($b, 'missing', '17'), put($b, 'single', 9),
    put($b, 'generation', 3), put($b, 'last', new stdClass), put($b, 'shared', 8));
$b->label = ' copy ';
var_dump($a->single, $a->generation, $b->generation, $b->label, $number, $a->tags, $b->tags);
unset($a);
try {
    $number = [];
} catch (TypeError $e) {
    echo "clone still typed\n";
}
unset($b);
$number = [];
var_dump($number);

// Detach a wide table with a typed reference after the scalar prefix.
// The map holds its key through a value array and the peer points back.
gc_collect_cycles();
$map = new WeakMap;
$a = new WideOwner;
$number = 4;
// Only the two peers own this array when the collector releases them.
$a->tags = [$number];
$a->shared =& $number;
$b = clone $a;
$a->peer = $b;
$b->peer = $a;
$map[$a] = [$a, $b];
$weak = WeakReference::create($b);
unset($a, $b);
$before = gc_status();
$count = gc_collect_cycles();
$after = gc_status();
var_dump($count, $after['collected'] - $before['collected'], $after['runs'] - $before['runs'],
    $after['roots'], $weak->get(), count($map));
$number = 'released';
var_dump($number);
