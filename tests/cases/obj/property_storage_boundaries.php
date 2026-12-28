<?php
class PairSlots {
    public int $number = 2;
    public array $items = ['initial' => [1]];
    public function read(): int { return $this->number; }
}

class TripleSlots extends PairSlots {
    public string $missing;
    public function label(): string { return $this->missing ?? 'unset'; }
}

#[AllowDynamicProperties]
class FourSlots extends TripleSlots {
    public int $score = 0 {
        set { $this->score = $value + 1; }
    }
    public function __clone() { $this->score++; }
}

function exerciseSlots($source, $repeat, $items, $same, $text, $again, $fail) {
    $copy = clone $source;
    $copy->number++;
    $copy->items['initial'][] = $again;
    if ($copy instanceof TripleSlots) {
        echo $copy->label(), "\n";
        $copy->missing = $text;
        echo $copy->label(), "\n";
    }
    if ($copy instanceof FourSlots) {
        $copy->dynamic[] = $copy->score;
        var_dump($source->score, $copy->score, $source->dynamic, $copy->dynamic);
    }
    var_dump($repeat->read(), $copy->read(), $items === $same, $source->items, $copy->items);
    if ($fail) throw new Exception("leave");
    return $copy;
}

foreach ([new PairSlots, new TripleSlots, new FourSlots] as $source) {
    if ($source instanceof FourSlots) {
        $source->dynamic = ['start'];
        $source->score = 7;
    }
    $text = str_repeat("ab", 3);
    $alias =& $source->number;
    $copy = exerciseSlots($source, $source, $source->items, $source->items, $text, $text, false);
    unset($source->number);
    try { $alias = []; } catch (TypeError $e) { echo "clone holds type\n"; }
    unset($copy);
    $alias = [];
    unset($alias);
    $source->number = 10;
    $sole =& $source->number;
    unset($sole);
    try {
        exerciseSlots($source, $source, $source->items, $source->items, $text, $text, true);
    } catch (Exception $e) {
        echo $e->getMessage(), " ", $source->read(), "\n";
    }
}

class CyclicSlots extends PairSlots {
    public ?self $peer = null;
    public function __destruct() { echo 'destroy ', $this->number, "\n"; }
}
function keepAliases($first, $second, $array, $again) {
    $first->peer = $second;
    return WeakReference::create($first);
}
$node = new CyclicSlots;
$rows = [$node];
$weak = keepAliases($node, $node, $rows, $rows);
unset($node, $rows);
var_dump($weak->get() !== null);
gc_collect_cycles();
var_dump($weak->get());
