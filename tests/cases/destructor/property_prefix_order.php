<?php
// A final string and scalar table precede a typed alias and a nested destructor.
class ChildSlot {
    public function __construct(public string $label) {}
    public function __destruct() {
        echo "drop ", $this->label, "\n";
    }
}
class InlineSlots {
    public string $text;
    public array $items;
    public int $typed;
    public ChildSlot $child;
}
class HeapSlots extends InlineSlots {
    public array $tail;
}

foreach ([InlineSlots::class, HeapSlots::class] as $class) {
    $value = 23;
    $key = str_repeat("k\0", 5);
    $object = new $class;
    $object->text = str_repeat('x', 80);
    $object->items = [$key => 42];
    $object->typed =& $value;
    $object->child = new ChildSlot('first');
    if ($object instanceof HeapSlots) {
        $object->tail = [new ChildSlot('second')];
    }
    $copy = clone $object;
    unset($object);
    try {
        $value = [];
    } catch (TypeError $e) {
        echo "still typed\n";
    }
    debug_zval_dump($key);
    unset($copy);
    $value = [];
    debug_zval_dump($key);
    var_dump($value);
}
