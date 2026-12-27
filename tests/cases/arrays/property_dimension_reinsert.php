<?php
class OrderedValues {
    public array $items = [];
    function touch($key) {
        $value = $this->items[$key];
        unset($this->items[$key]);
        $this->items[$key] = $value;
        return $value;
    }
    function contains($key) {
        return is_string($key) && isset($this->items[$key]) && $this->items[$key] > 2;
    }
    function inspect($key) {
        return [$this->items[$key] ?? 'missing', empty($this->items[$key])];
    }
    function replace($key, $value) {
        $this->items[$key] = [$value];
    }
}

$bag = new OrderedValues();
for ($i = 0; $i < 32; ++$i) {
    $bag->items["key$i"] = $i;
}
$sum = 0;
for ($i = 0; $i < 800; ++$i) {
    $key = 'key'.(1 + $i % 19);
    $sum += $bag->touch($key) + (int) $bag->contains($key);
    $bag->inspect($key);
    $bag->replace('header', (string) $i);
}
echo $sum, ' ', key($bag->items), ' ', implode(',', array_keys($bag->items)), "\n";
$copy = $bag->items;
$bag->touch('key20');
var_dump(array_key_last($copy), array_key_last($bag->items));
foreach ($bag->items as $key => $value) {
    $bag->touch($key);
    if ($key === 'key22') break;
}
var_dump(key($bag->items), array_key_last($bag->items));
$external = 5;
$bag->items['ref'] =& $external;
$bag->items['null'] = null;
$bag->items['01'] = 'text';
$bag->items[1] = 7;
$bag->items["a\0b"] = 9;
foreach (['ref', 'null', '01', '1', "a\0b", 'missing'] as $k) {
    var_dump($bag->contains($k), $bag->inspect($k));
    if ($k !== 'missing') var_dump($bag->touch($k));
}
$external = 12;
var_dump($bag->items['ref']);
set_error_handler(function ($level, $message) use ($bag) {
    echo $message, "\n";
    $bag->items = ['changed' => true];
});
$bag->touch('missing');
restore_error_handler();
var_dump($bag->items);

// A nested destructor must see the replacement and can write to the array.
class WatchReplacement {
    function __construct(private OrderedValues $bag) {}
    function __destruct() {
        var_dump($this->bag->items['header']);
        $this->bag->items['event'] = 'done';
    }
}
$bag->replace('header', new WatchReplacement($bag));
$bag->replace('header', 'new');
var_dump($bag->items['event']);

// An overriding getter must run twice for a successful isset and read.
class CountedValues extends OrderedValues {
    public int $reads = 0;
    public array $items = ['test' => 4] {
        get {
            ++$this->reads;
            return $this->items;
        }
    }
}
$counted = new CountedValues();
var_dump($counted->contains('test'), $counted->contains('absent'), $counted->reads);
