<?php
function observed_loop($sum, $n) {
    for ($i = 0; $i < $n; $i++) {
        $sum += $i;
    }
    var_dump($sum, $i);
}

observed_loop(0, 10000);
observed_loop(PHP_INT_MAX - 10000000, 10000);
