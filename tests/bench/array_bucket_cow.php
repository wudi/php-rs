<?php
$n = 10000;
$source = range(0, 1023);
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $copy = $source;
    $copy[0] = $i;
    unset($copy);
}
echo (hrtime(true) - $start) / $n, "\n";
