<?php
// iters: 1000000
$n = 1000000;
$a = [0];
$alias =& $a;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $alias[0] = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
