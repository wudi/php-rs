<?php
// Alternate keyed and value-only reads on independent cursors over one store.
$owner = new ArrayObject(['a' => 1, 'b' => 2, 'c' => 3, 'd' => 4]);
$left = $owner->getIterator();
$right = $owner->getIterator();
$right->seek(1);
foreach ($left as $key => $value) {
    if ($key === 'a') unset($owner['b']);
    echo $key, $value, '/', $left->key(), '/', $right->key(), $right->current(), "\n";
    if ($key === 'c') break;
}
$right->next();
var_dump($left->current(), $right->current());
foreach ($right as $value) echo $value, ':', $left->current(), "\n";
$owner[] = 5;
var_dump($right->valid(), $right->key(), $right->current());

$storage = new SplObjectStorage();
foreach ([$left, $right] as $it) $storage[$it] = $it->key();
$left->__construct([10, 20]);
$owner->exchangeArray(['x' => 6]);
foreach ($storage as $it) {
    $it->rewind();
    var_dump($storage->getInfo(), $it->key(), $it->current());
}
