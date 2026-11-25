<?php
// iters: 1000000
class WriteTarget { public int $value = 0; }
$n = 1000000;
$o = new WriteTarget;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $o->value = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
