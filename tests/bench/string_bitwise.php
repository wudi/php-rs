<?php
$n = 200000;
$left = str_repeat("\0\xffab", 64);
$right = str_repeat("\xff\0BA", 63);
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $or = $left | $right;
    $and = $left & $right;
    $xor = $left ^ $right;
    $not = ~$left;
}
echo (hrtime(true) - $start) / $n, "\n";
