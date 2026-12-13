<?php
function cycleNode($label, &$next) {
    yield $label;
    yield from $next;
}
$a = cycleNode("a", $b);
$b = cycleNode("b", $c);
$c = cycleNode("c", $a);
var_dump($a->current(), $b->current(), $c->current());
$a->next();
$b->next();
try {
    $c->next();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
