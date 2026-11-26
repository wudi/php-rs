<?php
// iters: 200000
$n = 200000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = str_repeat('a', 24);
    $alias = $value;
    unset($alias, $value);
}
echo (hrtime(true) - $start) / $n, "\n";
