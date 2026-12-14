<?php
$n = 1000000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $value = (string) $i;
}
$elapsed = hrtime(true) - $start;
if ($value !== '999999') throw new LogicException('Unexpected result');
echo $elapsed / $n, "\n";
