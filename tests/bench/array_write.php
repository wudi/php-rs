<?php
// iters: 1000000
$n = 1000000;
$a = [0];
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $a[0] = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
