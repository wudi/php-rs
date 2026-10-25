<?php
// zend_hash_move_forward_ex stops at nNumUsed: a cursor parked past the end
// becomes valid again once offsetSet appends (bug77903).
$a = new ArrayIterator();
$a->rewind();
var_dump($a->valid(), $a->current());
$a->offsetSet(1, 1);
var_dump($a->valid(), $a->current());
$a->next();
var_dump($a->valid(), $a->current());
$a->offsetSet(4, 4);
var_dump($a->valid(), $a->current());
$a->next();
$a->next();
var_dump($a->valid(), $a->current());
$a->offsetSet(2, 2);
var_dump($a->valid(), $a->current());
