<?php
// iters: 20000
class BenchCycleNode {
    public ?self $next = null;
}
$n = 20000;
$before = gc_status();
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
$elapsed = hrtime(true) - $t;
$after = gc_status();
if ($after['collected'] - $before['collected'] !== 2 * $n ||
    $after['runs'] - $before['runs'] !== intdiv($n, 1000)) {
    throw new LogicException('Unexpected object cycle collection');
}
echo $elapsed / $n, "\n";
