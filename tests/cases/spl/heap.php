<?php
// SplMaxHeap / SplMinHeap: ordering, top/extract/count/isEmpty, key() counting
// down from count-1, and the empty-heap exceptions.
$h = new SplMaxHeap();
foreach ([3, 1, 4, 1, 5, 9, 2, 6] as $v) {
    $h->insert($v);
}
echo count($h), " ", $h->count(), " ", var_export($h->isEmpty(), true), "\n";
echo $h->top(), "\n";
$out = [];
while (!$h->isEmpty()) {
    $out[] = $h->extract();
}
echo implode(",", $out), "\n";

$m = new SplMinHeap();
foreach ([3, 1, 4, 1, 5, 9, 2, 6] as $v) {
    $m->insert($v);
}
$out = [];
foreach ($m as $k => $v) {
    echo "$k=>$v ";
}
echo "\ncount after foreach ", count($m), "\n";

foreach ([new SplMaxHeap(), new SplMinHeap()] as $e) {
    foreach (['top', 'extract'] as $op) {
        try {
            $e->$op();
        } catch (RuntimeException $ex) {
            echo get_class($ex), ": ", $ex->getMessage(), "\n";
        }
    }
    var_dump($e->current(), $e->key(), $e->valid());
}

// key() on a non-consuming walk is the index from the top
$k = new SplMaxHeap();
foreach ([10, 30, 20] as $v) {
    $k->insert($v);
}
$k->rewind();
while ($k->valid()) {
    echo $k->key(), ":", $k->current(), " ";
    $k->next();
}
echo "\n";

// compare() without a subclass uses the builtin max/min ordering
$mx = new SplMaxHeap();
$mn = new SplMinHeap();
var_dump($mx->compare(1, 2), $mx->compare(2, 1), $mx->compare(2, 2));
var_dump($mn->compare(1, 2), $mn->compare(2, 1), $mn->compare(2, 2));

// clone copies the heap; extract on one leaves the other alone
$c = new SplMaxHeap();
$c->insert(10);
$c->insert(20);
$d = clone $c;
echo $d->extract(), " ", count($c), " ", count($d), "\n";
