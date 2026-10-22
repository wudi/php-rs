<?php
// iters: 1000000
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = $s + strlen("abc");
}
echo (hrtime(true) - $t) / $n, "\n";
