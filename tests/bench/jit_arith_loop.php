<?php
// iters: 3000000
function jit_arith_sum($iterations) {
    $sum = 0;
    for ($i = 0; $i < $iterations; ++$i) {
        $sum += $i;
    }
    return $sum;
}

$iterations = isset($argv[1]) ? (int) $argv[1] : 3000000;
if ($iterations < 1 || $iterations > 3000000) {
    exit(1);
}
$start = hrtime(true);
$sum = jit_arith_sum($iterations);
$elapsed = hrtime(true) - $start;
if ($sum !== intdiv($iterations * ($iterations - 1), 2)) {
    exit(1);
}
echo $elapsed / $iterations, "\n";
