<?php
// Packed and mixed tables can share strings through several separations.
function snapshots(int $count): void {
    $text = str_repeat("a\0b", 11);
    $packed = array_fill(0, $count, $text);
    unset($packed[1]);
    $map = [];
    foreach ($packed as $i => $value) {
        $map["key\0" . $i] = $value;
    }
    $original = $map;
    foreach ($map as $key => $value) {
        $map[$key][0] = 'x';
        if ($key === "key\0" . 2) {
            unset($map[$key]);
        }
    }
    $packed[] = $map;
    $copy = $packed;
    $copy[$count]["key\0" . 0] .= '!';
    unset($packed, $map);
    var_dump(count($original), count($copy[$count]), $original["key\0" . 0] === $text,
        $copy[$count]["key\0" . 0] === 'x' . substr($text, 1) . '!');
}
foreach ([3, 8, 17, 129, 1025] as $count) {
    snapshots($count);
}

class BufferLeaf {
    public function __construct(private string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

#[AllowDynamicProperties]
class BufferOwner {
    public int $number = 1;
    public string $missing;
    public array $items = [];
    public ?self $cycle = null;
    public string $tag = 'init' {
        get { return strtoupper($this->tag); }
        set { $this->tag = trim($value); }
    }
}

$owner = new BufferOwner();
$owner->tag = ' hello ';
$alias =& $owner->number;
$owner->items = [new BufferLeaf('first'), ['nested' => new BufferLeaf('second')]];
$owner->extra = new BufferLeaf('dynamic');
$copy = clone $owner;
$copy->items[] = new BufferLeaf('copy');
$alias = 7;
unset($owner);
var_dump($copy->tag, $copy->number, isset($copy->missing));
try {
    $alias = [];
} catch (TypeError $e) {
    echo "still typed\n";
}
unset($copy);
$alias = [];
var_dump($alias);

$cycle = new BufferOwner();
$cycle->cycle = $cycle;
$cycle->items[] = new BufferLeaf('cycle');
$weak = WeakReference::create($cycle);
unset($cycle);
gc_collect_cycles();
var_dump($weak->get());

// The typed source follows a prefix of already retired scalar slots.
#[AllowDynamicProperties]
class BufferSuffix {
    public string $label = 'row';
    public array $values = [1, 2, 3];
    public ?int $unset;
    public int $limit = 8;
    public string $tail = 'last';
}

$row = new BufferSuffix();
$row->note = str_repeat('a', 32);
$limit =& $row->limit;
$other = clone $row;
unset($row);
try {
    $limit = 'bad';
} catch (TypeError $e) {
    echo "suffix still typed\n";
}
unset($other);
$limit = 'free';
var_dump($limit);
