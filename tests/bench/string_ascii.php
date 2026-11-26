<?php
// iters: 100000; one lowercase/uppercase pair per iteration.
$value = str_repeat('aB', 128);
$n = 100000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $lower = strtolower($value);
    $upper = strtoupper($value);
    unset($lower, $upper);
}
echo (hrtime(true) - $start) / $n, "\n";
