<?php
// SplPriorityQueue: extract flags, top/extract, compare, and the serialized
// state shape.
$q = new SplPriorityQueue();
$q->insert('low', 1);
$q->insert('high', 9);
$q->insert('mid', 5);
echo $q->getExtractFlags(), "\n";
var_dump($q->top(), $q->extract());

foreach ([SplPriorityQueue::EXTR_DATA, SplPriorityQueue::EXTR_PRIORITY, SplPriorityQueue::EXTR_BOTH] as $f) {
    $c = clone $q;
    echo $c->setExtractFlags($f), "\n";
    var_dump($c->top());
    var_dump($c->extract());
}

try {
    (new SplPriorityQueue())->setExtractFlags(0);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

// only the three low bits survive the mask
$m = new SplPriorityQueue();
var_dump($m->setExtractFlags(4), $m->getExtractFlags());
var_dump($m->setExtractFlags(0x1F), $m->getExtractFlags());

// priorities of mixed types compare like `<=>`
$t = new SplPriorityQueue();
$t->setExtractFlags(SplPriorityQueue::EXTR_PRIORITY);
foreach ([1, "2", 1.5, null, true, "abc"] as $p) {
    $t->insert('d', $p);
}
while (!$t->isEmpty()) {
    var_dump($t->extract());
}

// subclass compare() receives priorities, not data
class ReverseQueue extends SplPriorityQueue
{
    public function compare(mixed $a, mixed $b): int
    {
        return $b <=> $a;
    }
}
$r = new ReverseQueue();
foreach (['a' => 1, 'b' => 3, 'c' => 2] as $data => $prio) {
    $r->insert($data, $prio);
}
while (!$r->isEmpty()) {
    echo $r->extract();
}
echo "\n";

// serialize round-trips the flags and the heap contents
$s = new SplPriorityQueue();
$s->setExtractFlags(SplPriorityQueue::EXTR_BOTH);
$s->insert('x', 7);
$s->insert('y', 3);
$ser = serialize($s);
echo $ser, "\n";
$u = unserialize($ser);
echo $u->getExtractFlags(), "\n";
var_dump($u->extract(), $u->extract());
