<?php
// iters: 1000000
class C { public $v = 1; function get() { return $this->v; } }
$c = new C();
$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s = $s + $c->get();
}
echo (hrtime(true) - $t) / $n, "\n";
