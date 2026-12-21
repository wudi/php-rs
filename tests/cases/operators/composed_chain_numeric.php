<?php
function composed_chain_inner($value, $rate, $offset) {
    $value *= $rate;
    $value += $offset;
    return $value;
}

function composed_chain_outer($value, $rate) {
    return composed_chain_inner($value, $rate, 0.25) - 1;
}

var_dump(composed_chain_outer(2, 1.5));
var_dump(composed_chain_outer(3 & 7, 2));
