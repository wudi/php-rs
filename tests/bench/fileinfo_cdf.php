<?php
// iters: 10000; decode and format CDF allocation tables and summary properties.
ob_start();
require __DIR__ . '/../cases/fileinfo/cdf_master_sat.php';
ob_end_clean();
$expected = $detector->buffer($sample);
$n = 10000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = $detector->buffer($sample);
}
$elapsed = hrtime(true) - $start;
if ($value !== $expected) throw new Exception('CDF output changed');
echo $elapsed / $n, "\n";
