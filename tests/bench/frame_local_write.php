<?php
// iters: 1000000
function add_with_local($a, $b) {
    $sum = $a;
    $sum += $b;
    return $sum;
}
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = add_with_local($s, $i);
}
echo (hrtime(true) - $t) / $n, "\n";
