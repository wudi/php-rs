<?php
// iters: 1000000
function add($a, $b) { return $a + $b; }
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = add($s, $i);
}
echo (hrtime(true) - $t) / $n, "\n";
