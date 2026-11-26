<?php
error_reporting(0);
$n = 200000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = 'ZZ99';
    ++$value;
}
echo (hrtime(true) - $start) / $n, "\n";
