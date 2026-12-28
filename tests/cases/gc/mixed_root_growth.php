<?php
class BufferedLink { public $next; }

gc_collect_cycles();
$map = new WeakMap;
$live = [];
$initial = gc_status();
$limit = $initial['threshold'] - 1;
for ($i = 0; $i < $limit; ++$i) {
    $live[] = $node = new BufferedLink;
    unset($node);
}
unset($live[3], $live[11]);
for ($i = 0; $i < 2; ++$i) {
    $live[] = $node = new BufferedLink;
    unset($node);
}
$full = gc_status();
var_dump($full['roots'], $full['runs'] - $initial['runs']);
$live[] = $node = new BufferedLink;
unset($node);
$grown = gc_status();
var_dump($grown['runs'] - $initial['runs'], $grown['threshold'], $grown['buffer_size'], $grown['roots']);
unset($live);
gc_collect_cycles();
for ($round = 0; $round < 3; ++$round) {
    $before = gc_status();
    for ($i = 0; $i < 64; ++$i) {
        $node = new BufferedLink;
        $node->next = [$node, $node];
        unset($node);
    }
    $count = gc_collect_cycles();
    $after = gc_status();
    var_dump($count, $after['collected'] - $before['collected'], $after['roots']);
}
