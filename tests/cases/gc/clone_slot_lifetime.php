<?php
class SlotPair {
    public int $shared;
    public string $sole;
}
class SlotGroup extends SlotPair {
    public $empty;
    public float $scale = -0.0;
    public bool $enabled = true;
    public array $items = [['original']];
    public string $label = '';
    public ?self $next = null;
}

foreach ([SlotPair::class, SlotGroup::class] as $class) {
    $source = new $class;
    $number = 7;
    $source->shared =& $number;
    $text = str_repeat('x', 12);
    $source->sole =& $text;
    unset($text);
    if ($source instanceof SlotGroup) $source->label = str_repeat('ab', 7);
    $copy = clone $source;
    $copy->shared++;
    $copy->sole[0] = 'Y';
    var_dump($number, $source->sole, $copy->sole);
    if ($copy instanceof SlotGroup) {
        $copy->items[0][] = 'copy';
        $copy->label[0] = 'C';
        var_dump($source->items, $copy->items, $source->label, $copy->label);
        $copy->next = $copy;
        $copy->items[] = $copy;
    }
    unset($source);
    try {
        $number = [];
    } catch (TypeError $e) {
        echo "still typed\n";
    }
    $watch = WeakReference::create($copy);
    unset($copy);
    var_dump(gc_collect_cycles(), $watch->get());
    $number = [];
    var_dump($number);
}

// An external owner can reach nodes on either side of it in root order.
// Repeated passes must discard all ranges from the previous graph.
foreach ([4, 1, 6] as $length) {
    $head = new SlotGroup;
    $tail = $head;
    for ($i = 0; $i < $length; $i++) {
        $tail->next = new SlotGroup;
        $tail = $tail->next;
    }
    $tail->items = [$head, $head];
    $watch = WeakReference::create($head);
    unset($head);
    var_dump(gc_collect_cycles(), $watch->get() === $tail->items[1]);
    unset($tail);
    var_dump(gc_collect_cycles(), $watch->get(), gc_collect_cycles());
}
