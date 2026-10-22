<?php
// SplDoublyLinkedList: stack/queue ops, offsets, cursor and error classes.
$d = new SplDoublyLinkedList();
$d->push(1);
$d->push(2);
$d->unshift(0);
echo count($d), "|", $d->bottom(), "|", $d->top(), "|", $d->isEmpty() ? "y" : "n", "\n";
$d->add(1, 9);
echo implode(",", iterator_to_array($d)), "\n";
$d->offsetSet(2, 8);
$d->offsetSet(null, 7);
echo $d[1], "|", $d->offsetExists(4), "|", $d->offsetExists(5) ? "y" : "n", "\n";
unset($d[0]);
echo count($d), "|", $d->bottom(), "\n";
echo $d->pop(), "|", $d->shift(), "|", count($d), "\n";

$d->rewind();
while ($d->valid()) {
    echo $d->key(), ":", $d->current(), " ";
    $d->next();
}
echo "\n";
$d->rewind();
$d->prev();
var_dump($d->current());

foreach ([[fn() => $d->pop(), 1], [fn() => $d->shift(), 1], [fn() => $d->top(), 1], [fn() => $d->bottom(), 1]] as [$f]) {
    $e = new SplDoublyLinkedList();
    $e->push('x');
    $f();
    try {
        $f();
    } catch (Throwable $x) {
        echo get_class($x), ": ", $x->getMessage(), "\n";
    }
}

$r = new SplDoublyLinkedList();
foreach ([[0, 1], [1, 2], [-1, 3], ['x', 4]] as [$i, $v]) {
    try {
        $r->add($i, $v);
        echo "add ok ", count($r), "\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
foreach (['offsetGet', 'offsetExists', 'offsetUnset', 'offsetSet'] as $m) {
    try {
        $m === 'offsetSet' ? $r->$m(9, 1) : $r->$m(9);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
    try {
        $m === 'offsetSet' ? $r->$m('s', 1) : $r->$m('s');
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
