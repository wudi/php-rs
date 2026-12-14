<?php
// iters: 1000000
function add($a, $b) { return $a + $b; }
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = add($s, $i);
}
$elapsed = hrtime(true) - $t;
if ($s !== intdiv($n * ($n - 1), 2)) throw new LogicException('Unexpected loop result');
echo $elapsed / $n, "\n";
