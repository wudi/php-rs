<?php
// A by-ref generator yielding a constant/temporary only warns, and still
// yields the value.
function &gen() {
    yield 1;
    yield 2 + 3;
    $x = 4;
    yield $x;
}
foreach (gen() as $k => &$v) {
    echo $k, ': ', $v, "\n";
}
