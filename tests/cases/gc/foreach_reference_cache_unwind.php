<?php
class CacheWatch {
    public ?CacheWatch $link = null;
    public string $name;

    public function __construct(string $name) { $this->name = $name; }
    public function __destruct() { echo "drop ", $this->name, "\n"; }
}

$values = [1, 2, 3, 4];
array_splice($values, 2, 1, [8, 9]);
for ($i = 0; $i < 4; ++$i) {
    foreach ($values as $value) break;
}

$owner = new CacheWatch('owner');
$owner->link = $owner;
$weak = WeakReference::create($owner);

try {
    try {
        throw new Exception('unwind');
    } finally {
        foreach ($values as &$value) {
            $value =& $owner;
            $values[0] =& $value;
            break;
        }
        unset($value);
    }
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}

unset($owner);
gc_collect_cycles();
echo $weak->get() !== null ? "held\n" : "lost\n";

foreach ($values as $value) {
    echo "early\n";
    break;
}
gc_collect_cycles();
echo $weak->get() !== null ? "held\n" : "lost\n";

$weak->get()->link = null;
$values[0] = null;
unset($value, $owner, $values);
gc_collect_cycles();
var_dump($weak->get() === null);
