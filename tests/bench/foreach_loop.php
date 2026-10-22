<?php
// iters: 1000000
$a = range(1, 1000);
$n = 1000;
$s = 0;
$t = hrtime(true);
for ($j = 0; $j < $n; $j++) {
    foreach ($a as $v) {
        $s = $s + $v;
    }
}
echo (hrtime(true) - $t) / ($n * 1000), "\n";
