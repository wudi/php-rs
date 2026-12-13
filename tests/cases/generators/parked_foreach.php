<?php
function passThrough($stream) {
    return yield from $stream;
}
function wrapStream($stream, $depth) {
    while ($depth-- > 0) $stream = passThrough($stream);
    return $stream;
}
function keyedStream($items) {
    try {
        foreach ($items as $key => $value) {
            yield $key => $value;
        }
        yield "tail";
        return [$key, $value];
    } finally {
        echo "closed\n";
    }
}
function plainStream($items) {
    foreach ($items as $value) yield $value;
    return $value;
}

$ref = 7;
$items = [2 => 'a', 3 => 'removed', 'key' => 'b', 21 => 3, 8 => &$ref,
          'obj' => (object)['x' => 1], 'list' => [1, 2], 'end' => null, 4 => false];
unset($items[3]);
$leaf = keyedStream($items);
$stream = wrapStream($leaf, 16);
foreach ($stream as $k => $v) {
    if ($v === 3) {
        $ref = 42;
        $items[4] = "changed";
    }
    var_dump($k, $v, $leaf->key(), $stream->current());
}
var_dump($stream->getReturn());

$g = wrapStream(plainStream([10, 20, 30, 40, 50, 60]), 9);
$dest = &$alias;
foreach ($g as $i => $dest) {
    var_dump($i, $alias);
    if ($i === 2) {
        var_dump($g->send('skip'));
        try { $g->rewind(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
    }
}
var_dump($g->getReturn(), $alias);

class TypedTarget { public int $n = 0; }
$target = new TypedTarget;
$dest = &$target->n;
$g = wrapStream(plainStream([1, 2, 3, 'oops', 4]), 6);
try {
    foreach ($g as $dest) echo "int $dest\n";
} catch (TypeError $e) {
    var_dump($target->n, $g->key(), $g->current());
}
$g->next();
var_dump($g->current());
