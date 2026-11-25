<?php
// iters: 20000
$n = 20000;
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
echo (hrtime(true) - $t) / $n, "\n";
