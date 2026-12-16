<?php
// GH-18572: either the object handler or the property hash comparison
// can hit the stack limit first, depending on the initial stack position.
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
    throw new Exception("Expected a comparison stack error");
} catch (Error $e) {
    if (!in_array($e->getMessage(), [
        'Maximum call stack size reached during comparison',
        'Maximum call stack size reached during object comparison',
    ], true)) {
        throw $e;
    }
    echo "Comparison reached the stack limit\n";
}
