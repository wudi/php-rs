<?php
// Whole-program node mode: a node word is null when it is 0, so `is_object`
// and `is_null` test the word instead of folding a constant from the tag.
// `next` is an object for one node and null for the other, and both carry the
// same static tag.

class Link
{
    public $next;
    public $n;
}

$a = new Link();
$b = new Link();
$a->n = 1;
$b->n = 2;
$a->next = $b;

echo "obj(a)=", is_object($a), " null(b.next)=", is_null($b->next), " obj(b.next)=", is_object($b->next), "\n";
echo "int(a)=", is_int($a), " arr(a)=", is_array($a), " null(a)=", is_null($a), " scalar(a)=", is_scalar($a), "\n";
