<?php
function whole_counter($start, $limit) {
    for ($index = $start; $index < $limit; $index += 2) {
    }
    return $index;
}

var_dump(whole_counter(1, 0), whole_counter(0, 1), whole_counter(0, 10000));
var_dump(whole_counter(PHP_INT_MAX - 3, PHP_INT_MAX));
