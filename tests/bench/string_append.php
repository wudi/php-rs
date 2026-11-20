<?php
// iters: 200000
$n = 200000;
$s = "";
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s .= "abcde";
}
echo (hrtime(true) - $t) / $n, "\n";
