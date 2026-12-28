<?php
// A direct cursor may already be positioned when a clone starts sharing the store.
$it = new ArrayIterator(range(0, 7));
$it->seek(4);
$clone = clone $it;
$clone->seek(6);
unset($it[1], $it[2]);
$it[1] = 11;
var_dump($it->key(), $it->current(), $clone->key(), $clone->current());
$clone->next();
unset($it[7], $it[1]);
$it[] = 80;
var_dump($clone->key(), $it->key(), $it->getArrayCopy());

// Independent views follow the same root until a view gets its own store.
$owner = new ArrayObject(['a' => 1, 'b' => 2, 'c' => 3]);
$left = $owner->getIterator();
$right = $owner->getIterator();
$right->seek(2);
foreach ($left as $key => &$value) {
    $value *= 10;
    if ($key === 'b') break;
}
unset($value);
var_dump($left->key(), $right->key(), $owner->getArrayCopy());
$left->__construct(['x', 'y', 'z']);
$left->seek(2);
unset($owner['c'], $owner['b']);
$owner[] = 4;
var_dump($left->current(), $right->current());
$owner->exchangeArray(['replacement' => 9]);
$right->rewind();
var_dump($right->key(), $right->current(), $left->current());
