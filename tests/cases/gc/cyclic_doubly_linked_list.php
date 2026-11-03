<?php
// Bug #77345: a cyclic doubly linked list built under GC pressure. Each node
// keeps the whole ring reachable, so the collector must traverse cycles that
// reach back into the buffer without recursing into a stack overflow.
class Node
{
    public $previous;
    public $next;
}

$first = new Node();
$first->previous = $first;
$first->next = $first;

$current = $first;
for ($i = 0; $i < 20000; $i++) {
    $node = new Node();
    $next = $current->next;
    $node->previous = $current;
    $current->next = $node;
    $node->next = $next;
    $next->previous = $node;
    $current = $next;
}

gc_collect_cycles();
var_dump('end');
