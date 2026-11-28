<?php
function observed_loop($sum, $n) {
    $i = 0;
    while ($i < $n) {
        $sum = $sum + $i;
        $i = $i + 1;
    }
    var_dump($sum, $i);
}

observed_loop(0, 10000);
observed_loop(PHP_INT_MAX - 10000000, 10000);
