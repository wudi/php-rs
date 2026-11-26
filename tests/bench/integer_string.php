<?php
$n = 1000000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = (string) $i;
}
echo (hrtime(true) - $start) / $n, "\n";
