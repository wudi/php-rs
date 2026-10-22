<?php
// iters: 1000000
class P { public $v = 1; }
$o = new P();
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = $s + $o->v;
}
echo (hrtime(true) - $t) / $n, "\n";
