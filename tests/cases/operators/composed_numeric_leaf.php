<?php
function composed_leaf(int $x): int {
    return composed_square($x) + 2;
}

function composed_square(int $x): int {
    return $x * $x;
}

function composed_sub(int $x): int {
    return composed_square($x) - 2;
}

function composed_any($x) {
    return composed_square($x) + 2;
}

var_dump(composed_leaf(3 & 7), composed_leaf(4 & 7));
var_dump(composed_sub(5 & 7), composed_any(3));
