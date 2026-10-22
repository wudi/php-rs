<?php
// SplDoublyLinkedList serialize()/unserialize()/__serialize()/__unserialize(),
// cloning, debug info and inherited properties.
$d = new SplDoublyLinkedList();
$d->push('a');
$d->push([1, 2]);
var_dump($d->serialize());
var_dump(serialize($d));
var_dump((new SplDoublyLinkedList())->serialize());

$u = new SplDoublyLinkedList();
$u->push('old');
$u->unserialize('i:2;:s:1:"a";:i:5;');
var_dump(count($u), $u->getIteratorMode(), $u->bottom(), $u->top());
$u->unserialize('');
var_dump(count($u));
foreach (['s:1:"a";', 'i:0;:i:1;:bad', 'x'] as $bad) {
    try {
        $u->unserialize($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$w = new SplDoublyLinkedList();
$w->push('x');
var_dump($w->__serialize());
$w->__unserialize([1, ['y', 'z'], []]);
var_dump(count($w), $w->getIteratorMode(), $w->top());
foreach ([[1, [], 5], []] as $bad) {
    try {
        $w->__unserialize($bad);
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

class MyDll extends SplDoublyLinkedList
{
    public $p = 7;
    private $priv = 1;
}
$m = new MyDll();
$m->push(1);
var_dump($m->__serialize());
var_dump(serialize($m));
$n = unserialize(serialize($m));
var_dump($n->count(), $n->p);

print_r($d);
var_dump($m);

$q = new SplQueue();
$q->enqueue('a');
var_dump(serialize($q));
$c = clone $q;
$c->enqueue('b');
var_dump(count($q), count($c));

// the clone's cursor restarts at the head
$h = new SplDoublyLinkedList();
$h->push(1);
$h->push(2);
$h->rewind();
$h->next();
$i = clone $h;
var_dump($i->current(), $i->key(), $h->current(), $h->key());
