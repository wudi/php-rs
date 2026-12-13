<?php
function parkedLeaf($value) {
    try {
        yield "first";
        yield 12 => $value;
        yield "label" => "third";
        $sent = yield "send";
        yield $sent;
        yield from [10 => "array", "key" => 42, 17 => false];
        yield "after";
        return 71;
    } catch (Exception $e) {
        yield $e->getMessage();
        return 72;
    } finally {
        echo "leaf done\n";
    }
}
function parkedParent($leaf) {
    return yield from $leaf;
}

$leaf = parkedLeaf("local");
$g = parkedParent(parkedParent($leaf));
for ($i = 0; $i < 4; ++$i) {
    if ($i) $g->next();
    var_dump($g->key(), $g->current(), (new ReflectionGenerator($leaf))->getExecutingLine());
}
var_dump($g->send("received"));
while ($g->valid()) {
    var_dump($g->key(), $g->current());
    $g->next();
}
var_dump($g->getReturn());

$g = parkedParent(parkedParent(parkedLeaf("other")));
$g->rewind();
$g->next();
var_dump($g->throw(new Exception("injected")));
$g->next();
var_dump($g->getReturn());
