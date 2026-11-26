<?php
// iters: 1000000
$n = 1000000;
$a = ['target' => 7, 'other' => 9];
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $s = $s + $a['target'];
}
echo (hrtime(true) - $t) / $n, "\n";
