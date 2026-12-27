<?php
// Shared slots precede both a typed reference and the last array owner.
class PrefixHolder {
    public $name, $items, $other, $count;
    public int $typed = 7;
    public $last, $tail;
}

class PrefixChild {
    public function __construct(public string $name) {}
    public function __destruct() {
        echo "drop $this->name\n";
    }
}

function retirePrefix(bool $keepClone) {
    $holder = new PrefixHolder;
    $holder->name = $name = str_repeat('n', 17);
    $holder->items = [new PrefixChild('array')];
    $holder->other = $other = new PrefixChild('shared');
    $holder->count = 1;
    $alias =& $holder->typed;
    $holder->last = $holder->items;
    $holder->tail = new PrefixChild('tail');
    $copy = $keepClone ? clone $holder : null;
    $root = $holder;
    unset($root, $holder);
    try {
        $alias = 'free';
        echo "$alias\n";
    } catch (TypeError $e) {
        echo "typed\n";
    }
    unset($copy);
    $alias = 'released';
    var_dump($alias, strlen($name), $other->name);
}

retirePrefix(false);
retirePrefix(true);
