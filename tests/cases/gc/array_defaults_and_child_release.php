<?php
class DefaultTable {
    public int $pending;
    public $first, $second, $third;
    public array $items = [];
    public array $nested = [['seed']];
    public string $label = '';
    public int $number = 7;
}
class ReleaseWitness {
    public function __construct(public string $name) {}
    public function __destruct() { echo "drop $this->name\n"; }
}

$a = new DefaultTable;
$b = new DefaultTable;
$a->items[] = 1;
$a->nested[0][] = 'changed';
$alias =& $a->number;
$copy = clone $a;
$copy->nested[0][0] = 'copy';
$copy->number++;
var_dump($alias, $a->nested, $copy->nested, $b->nested, $b->items, isset($b->pending));
unset($a);
try {
    $alias = [];
} catch (TypeError $e) {
    echo "typed clone\n";
}
unset($copy);
$alias = [];
var_dump($alias);

// Clear existing root indices. Each shared child is checked at its own
// release point, including the last owner of a repeated slot.
$shared = new ReleaseWitness('shared');
$last = new ReleaseWitness('last');
$b->first = $shared;
$b->second = $last;
$b->third = $last;
$b->items = [new ReleaseWitness('array')];
unset($last);
gc_collect_cycles();
unset($b);
echo "parent gone\n";
unset($shared);

class FinalTable extends DefaultTable {
    public function __destruct() { echo "cycle $this->label\n"; }
}
foreach (['one', 'two'] as $name) {
    $owner = new FinalTable;
    $owner->label = $name;
    $owner->first = $owner;
    $owner->items = [$owner, $owner];
    unset($owner);
}
var_dump(gc_collect_cycles(), gc_collect_cycles());
