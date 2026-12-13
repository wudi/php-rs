<?php
function bridgeStream($inner) {
    $r = yield from $inner;
    yield "parent" => $r;
    return 'done';
}
function sharedItems() {
    try {
        yield from ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h'];
        yield 'other';
        return 'normal';
    } catch (Exception $e) {
        yield $e->getMessage();
        return 'caught';
    } finally {
        echo "finally\n";
    }
}
$inner = sharedItems();
$a = bridgeStream($inner);
$b = bridgeStream($inner);
var_dump($a->current(), $b->current());
foreach ($a as $k => $v) {
    var_dump($k, $v, $b->current());
    if ($v === 'c') {
        $b->next();
        var_dump($a->current());
    }
    if ($v === 'f') {
        var_dump($a->throw(new Exception("break")));
    }
}
var_dump($a->getReturn(), $inner->getReturn());
unset($a, $b, $inner);
gc_collect_cycles();

$outer = bridgeStream(sharedItems());
$weak = WeakReference::create($outer);
foreach ($outer as $x) {
    if ($x === 'd') break;
}
unset($outer);
gc_collect_cycles();
var_dump($weak->get());

function throwingDelegate($source) {
    try {
        yield from $source;
    } catch (Exception $e) {
        yield $e->getMessage();
    }
}
foreach ([[1, 2, 3], new ArrayIterator([1, 2, 3])] as $source) {
    $g = throwingDelegate($source);
    var_dump($g->current(), $g->throw(new Exception("caught")));
}
