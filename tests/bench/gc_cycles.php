<?php
// iters: 20000
class BenchCycleNode {
    public ?self $next = null;
}
$n = 20000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $left = new BenchCycleNode;
    $right = new BenchCycleNode;
    $left->next = $right;
    $right->next = $left;
    unset($left, $right);
    if ($i % 1000 === 999) {
        gc_collect_cycles();
    }
}
gc_collect_cycles();
echo (hrtime(true) - $t) / $n, "\n";
