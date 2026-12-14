<?php
class ThresholdNode { public $next; }

gc_collect_cycles();
$live = [];
$limit = gc_status()['threshold'] - 1;
for ($i = 0; $i < $limit; ++$i) {
    $node = new ThresholdNode;
    $live[] = $node;
    unset($node);
}
$before = gc_status();
unset($live[1], $live[3]);
for ($i = 0; $i < 2; ++$i) {
    $node = new ThresholdNode;
    $live[] = $node;
    unset($node);
}
$after = gc_status();
var_dump($before['roots'], $after['roots'], $after['runs'] - $before['runs']);
unset($live);
gc_collect_cycles();

class ThresholdFinalizer {
    public $cycle;
    function __destruct() {
        $head = $tail = new ThresholdNode;
        for ($i = 1; $i < 100; ++$i) $tail = $tail->next = new ThresholdNode;
        $tail->next = $head;
    }
}
$owner = new ThresholdFinalizer;
$owner->cycle = $owner;
unset($owner);
var_dump(gc_collect_cycles(), gc_collect_cycles());
