<?php
function branch_loop(int $limit, int $stop, int $sum): void {
    hrtime(true);
    for ($i = 0; $i < $limit; ++$i) {
        if (($i & 1) == 0) {
            $sum += $i;
        } else {
            $sum -= $i;
        }
        if ($i == $stop) {
            break;
        }
    }
    var_dump($i, $sum);
}

branch_loop(100, 64, 0);
branch_loop(5, -1, PHP_INT_MAX - 1);
