<?php
// iters: 100000
$value = str_repeat('a', 256);
$n = 100000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $copy = $value;
    $copy[0] = 'b';
    unset($copy);
}
echo (hrtime(true) - $start) / $n, "\n";
