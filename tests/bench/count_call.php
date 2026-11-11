<?php
// iters: 1000000
$n = 1000000;
$a = [1, 2, 3];
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = $s + count($a);
}
echo (hrtime(true) - $t) / $n, "\n";
