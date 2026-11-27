<?php
// iters: 100000
// A fresh caller frame needs its own pending-call buffer on every iteration.
function controlLeaf($a, $b) { return $a + $b; }
function controlMiddle($x) {
    return controlLeaf(controlLeaf($x, 1), controlLeaf($x, 2));
}
function controlOuter($x) { return controlMiddle($x) + controlMiddle($x + 1); }
for ($i = 0; $i < 100; $i++) { controlOuter($i); }
$n = 100000;
$sum = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) { $sum += controlOuter($i); }
echo (hrtime(true) - $t) / $n, "\n";
