<?php
// iters: 2000000
$n = 2000000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
}
$elapsed = hrtime(true) - $t;
if ($i !== $n) throw new LogicException('Unexpected loop result');
echo $elapsed / $n, "\n";
