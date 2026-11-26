<?php
// iters: 500000
$value = str_repeat('a', 256);
$n = 500000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $copy = $value;
    unset($copy);
}
echo (hrtime(true) - $start) / $n, "\n";
