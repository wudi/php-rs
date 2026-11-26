<?php
// iters: 500000
$n = 500000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = $i;
    $alias =& $value;
    unset($alias, $value);
}
echo (hrtime(true) - $start) / $n, "\n";
