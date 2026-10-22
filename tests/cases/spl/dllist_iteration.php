<?php
// Iterator modes: LIFO/FIFO, delete-on-iterate, frozen SplQueue/SplStack,
// and subclass overrides switching to the user iterator protocol.
$s = new SplStack();
$s->push(1);
$s->push(2);
$s->push(3);
foreach ($s as $k => $v) {
    echo "$k=>$v ";
}
echo "|", $s->getIteratorMode(), "\n";
$q = new SplQueue();
$q->enqueue('a');
$q->enqueue('b');
echo $q->dequeue(), "|", $q->getIteratorMode(), "\n";
foreach ([[new SplQueue(), 2], [new SplStack(), 0], [new SplStack(), 4], [new SplStack(), 6], [new SplQueue(), -1]] as [$o, $m]) {
    try {
        echo $o->setIteratorMode($m), "\n";
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

$d = new SplDoublyLinkedList();
$d->push('x');
$d->push('y');
$d->push('z');
$d->setIteratorMode(SplDoublyLinkedList::IT_MODE_DELETE);
foreach ($d as $k => $v) {
    echo "$k=>$v count=", count($d), "\n";
}
echo "after ", count($d), "\n";

// mode changes mid-loop do not affect the running iterator
$m = new SplDoublyLinkedList();
$m->push(1);
$m->push(2);
$m->push(3);
$m->setIteratorMode(SplDoublyLinkedList::IT_MODE_FIFO);
foreach ($m as $v) {
    $m->setIteratorMode(SplDoublyLinkedList::IT_MODE_LIFO);
    echo $v;
}
echo "\n";

// the foreach cursor is separate from the object's own cursor
$c = new SplDoublyLinkedList();
$c->push(1);
$c->push(2);
foreach ($c as $v) {
    echo $v, "@", $c->key(), " ";
}
echo "|", var_export($c->valid(), true), "\n";

class MyDll extends SplDoublyLinkedList
{
    public function rewind(): void { echo "[rewind]"; parent::rewind(); }
    public function valid(): bool { echo "[valid]"; return parent::valid(); }
    public function current(): mixed { echo "[cur]"; return parent::current(); }
    public function key(): int { echo "[key]"; return parent::key(); }
    public function next(): void { echo "[next]"; parent::next(); }
}
$o = new MyDll();
$o->push(1);
$o->push(2);
foreach ($o as $k => $v) {
    echo "$k=>$v\n";
}
try {
    foreach ($o as &$v) {
        $v = 0;
    }
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
