<?php
// var.c:1076: serialize() raises the maximum call stack size Error instead of
// overflowing the native stack. The size depends on the machine, so only the
// shape of the message is asserted.
class Node { public $next; }
$first = new Node();
$node = $first;
for ($i = 0; $i < 30000; $i++) {
    $new = new Node();
    $node->next = $new;
    $node = $new;
}
try {
    serialize($first);
} catch (Error $e) {
    $ok = preg_match(
        '/^Maximum call stack size of \d+ bytes \(zend\.max_allowed_stack_size - zend\.reserved_stack_size\) reached\. Infinite recursion\?$/',
        $e->getMessage()
    );
    var_dump($ok);
    var_dump(get_class($e));
}
while ($next = $first->next) {
    $first->next = $next->next;
}
