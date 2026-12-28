<?php
class SlotWitness {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}
class SlotOwner {
    public string $label = 'owner';
    public array $defaults = ['left', 'right'];
    public $first;
    public int $number;
    public array $payload = [];
    public array $view {
        get => $this->payload;
        set { $this->payload = $value; }
    }
}

// Clear a shared prefix, then release an object before a typed reference.
// The clone must keep the type source until its own slot is retired.
$n = 7;
$a = new SlotOwner;
$a->first = new SlotWitness('first');
$a->number =& $n;
$child = new SlotWitness('shared');
$key = "part\0" . $n;
$a->view = [$key => $child, 'gap' => null, 'list' => [$child, 'gap', $child]];
unset($a->payload['gap'], $a->payload['list'][1]);
$b = clone $a;
$b->first = null;
$b->payload[$key] = new SlotWitness('replacement');
$b->payload['list'][] = 'tail';
var_dump(array_keys($a->view), array_keys($b->view['list']), $a->view[$key] === $child);
unset($child, $a);
try {
    $n = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
var_dump($b->number);
unset($b);
$n = [];
var_dump($n);

// Release repeated owners on both normal return and exception unwinding.
function retireSlots($value, $fail) {
    $s = str_repeat('ab', 9);
    $copy = $s;
    $pair = [$s, $value];
    $alias = $pair;
    $again = $value;
    if ($fail) throw new Exception('caught');
}
foreach ([false, true] as $fail) {
    try {
        retireSlots(new SlotWitness($fail ? 'throw' : 'return'), $fail);
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}

// Detach a collector-held table while its typed source has an external alias.
gc_collect_cycles();
$map = new WeakMap;
$cycle = new SlotOwner;
$external = 11;
$cycle->number =& $external;
$cycle->first = $cycle;
$watch = WeakReference::create($cycle);
$map[$cycle] = [$cycle];
unset($cycle);
$before = gc_status();
$count = gc_collect_cycles();
$after = gc_status();
var_dump($count, $after['collected'] - $before['collected'], $after['runs'] - $before['runs']);
var_dump($watch->get(), count($map));
$external = 'released';
var_dump($external);
