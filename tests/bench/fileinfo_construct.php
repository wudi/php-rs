<?php
// iters: 10000; construct shared embedded databases without copying the image.
$warm = new finfo();
unset($warm);
$n = 10000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $detector = new finfo();
    unset($detector);
}
echo (hrtime(true) - $start) / $n, "\n";
