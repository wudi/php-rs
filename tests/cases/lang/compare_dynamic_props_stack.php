<?php
// GH-18572: a chain of objects with dynamic properties compares through the
// property hashtable, so the stack-limit error is the hash wording.
#[AllowDynamicProperties]
class Node {
    public $next;
}
$first = new Node();
$first->previous = $first;
$first->next = $first;
$cur = $first;
for ($i = 0; $i < 50000; $i++) {
    $new = new Node();
    $new->previous = $cur;
    $cur->next = $new;
    $new->next = $first;
    $first->previous = $new;
    $cur = $new;
}
try {
    $first == $cur;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
