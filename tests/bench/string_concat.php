<?php
// iters: 1000000
$n = 1000000;
$s = "";
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = "x" . $i;
}
$elapsed = hrtime(true) - $t;
if ($s !== 'x999999') throw new LogicException('Unexpected result');
echo $elapsed / $n, "\n";
