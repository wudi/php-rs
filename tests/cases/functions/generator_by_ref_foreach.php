<?php
// A non-by-ref generator cannot be iterated by reference; a by-ref generator
// can. Yielding a non-reference from a by-ref generator only warns.
function gen() {
    yield 1;
}
function &genRef() {
    $x = 1;
    yield $x;
}
foreach (gen() as &$v) {
    echo "unreachable\n";
}
