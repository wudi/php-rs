<?php
// ParentIterator::accept is an @implementation-alias onto
// RecursiveFilterIterator::hasChildren. Resolving that alias by bare method
// name used to bind RecursiveArrayIterator::hasChildren instead, so accept()
// answered about its own cursor rather than the inner iterator's.
class Trivial extends ParentIterator {
    public function accept(): bool { return true; }
}
$it = new RecursiveArrayIterator([[1, 2], 3]);
$p = new Trivial($it);
$p->rewind();
var_dump($p->hasChildren(), $p->getInnerIterator()->hasChildren());

$q = new ParentIterator(new RecursiveArrayIterator([[1, 2], 3]));
$q->rewind();
var_dump($q->accept(), $q->valid());
