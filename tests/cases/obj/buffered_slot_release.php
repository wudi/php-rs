<?php
class SlotChild {
    public ?self $link = null;
    public function __construct(public string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}

#[AllowDynamicProperties]
class SlotParent {
    public SlotChild $first;
    public int $missing;
    public SlotChild $second;
    public int $count = 1;
    public array $items = [];
    public string $tag = '' {
        get { return strtoupper($this->tag); }
        set { $this->tag = trim($value); }
    }
}

function releaseLocals(SlotChild $child): WeakReference {
    $another = $child;
    $last = $another;
    return WeakReference::create($last);
}

gc_collect_cycles();
$weak = releaseLocals(new SlotChild('local'));
var_dump($weak->get());

// The first property can release a shared owner. The next one is final.
function unwindSlots(): void {
    $child = new SlotChild('last slot');
    $holder = new SlotParent();
    $holder->first = $holder->second = $child;
    unset($child);
    $after = new SlotChild('after');
    throw new Exception('unwound');
}
try {
    unwindSlots();
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

$row = new SlotParent();
$row->first = $row->second = new SlotChild('shared');
$row->tag = ' ok ';
$row->dynamic = new SlotChild('dynamic');
$row->items = ['left' => [$row->first], 'right' => new SlotChild('array')];
$count =& $row->count;
$other = clone $row;
unset($other->items['left'], $row);
$count = 3;
var_dump(isset($other->missing), $other->tag, $other->count, array_keys($other->items));
try {
    $count = [];
} catch (TypeError $e) {
    echo "typed\n";
}
unset($other);
$count = [];
var_dump($count);

$row = new SlotParent();
$row->first = $row->second = new SlotChild('cycle');
$row->first->link = $row->second;
$weak = WeakReference::create($row->first);
unset($row);
var_dump($weak->get() !== null);
gc_collect_cycles();
var_dump($weak->get());
