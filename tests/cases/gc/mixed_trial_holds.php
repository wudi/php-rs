<?php
class TrialNode {
    public ?self $next = null;
    public array $edges = [];
    public int $id = 0;
}

function collectTrial(): void {
    $before = gc_status();
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'],
        $after['runs'] - $before['runs'], $after['roots']);
}

gc_collect_cycles();
$a = new TrialNode;
$b = clone $a;
$c = new TrialNode;
$a->next = $b;
$b->next = $a;
$b->edges = [$c, $c];
$c->next = $b;
$watch = WeakReference::create($b);
unset($a, $b);
collectTrial();
var_dump($watch->get() === $c->next);
unset($c);
collectTrial();
var_dump($watch->get());

class FinalNode extends TrialNode {
    public function __destruct() { echo "final $this->id\n"; }
}
$x = new FinalNode;
$x->id = 1;
$y = clone $x;
$y->id = 2;
$x->next = $y;
$y->next = $x;
unset($x, $y);
collectTrial();

$map = new WeakMap;
$key = new TrialNode;
$key->next = $key;
$map[$key] = [$key];
$watch = WeakReference::create($key);
// The live key keeps the conditional value edge through a collection.
var_dump(gc_collect_cycles(), count($map), $watch->get() === $key);
unset($key);
collectTrial();
var_dump(count($map), $watch->get());
