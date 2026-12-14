<?php
// iters: 20000
$n = 20000;
$before = gc_status();
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $array = [];
    $array['self'] =& $array;
    unset($array);
    if ($i % 1000 === 999) {
        gc_collect_cycles();
    }
}
gc_collect_cycles();
$elapsed = hrtime(true) - $t;
$after = gc_status();
if ($after['collected'] - $before['collected'] !== $n ||
    $after['runs'] - $before['runs'] !== intdiv($n, 1000)) {
    throw new LogicException('Unexpected array cycle collection');
}
echo $elapsed / $n, "\n";
