<?php
function branch_loop($limit, $sum) {
    for ($i = 0; $i < $limit; $i++) {
        if (($i & 1) == 0) {
            $sum += $i;
        } else {
            $sum -= $i;
        }
    }
    return $sum;
}

var_dump(branch_loop(0, 9), branch_loop(10, 0));
var_dump(branch_loop(5, PHP_INT_MAX - 1));
