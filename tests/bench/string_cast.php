<?php
// iters: 1000000
$n = 1000000;
$s = "";
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = (string)$i;
}
echo (hrtime(true) - $t) / $n, "\n";
