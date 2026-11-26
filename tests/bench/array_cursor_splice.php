<?php
// iters: 10000
$n = 10000;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $a = range(0, 127);
    array_splice($a, 17, 3, [42]);
    $copy = $a;
    $copy[0] = $i;
    unset($copy);
    array_unshift($a, 7);
    unset($a);
}
echo (hrtime(true) - $t) / $n, "\n";
