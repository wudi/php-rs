<?php
// iters: 3000000
$n = 3000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = $s + $i;
}
echo (hrtime(true) - $t) / $n, "\n";
