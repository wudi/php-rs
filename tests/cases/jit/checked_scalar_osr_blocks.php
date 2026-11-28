<?php
function checked_branch_osr(int $limit, int $stop, int $sum): void {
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

checked_branch_osr(100, 64, 0);
checked_branch_osr(5, -1, PHP_INT_MAX - 1);
