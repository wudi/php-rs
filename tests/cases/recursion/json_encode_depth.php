<?php
// requires: json
// json_encoder.c:116: a native stack overflow is reported as JSON_ERROR_DEPTH
class Node { public $next; }
$first = new Node();
$node = $first;
for ($i = 0; $i < 30000; $i++) {
    $new = new Node();
    $node->next = $new;
    $node = $new;
}
var_dump(json_encode($first, depth: 500000));
var_dump(json_last_error());
var_dump(json_last_error_msg());
while ($next = $first->next) {
    $first->next = $next->next;
}
