<?php
// iters: 10000
$n = 10000;
$source = ['anchor' => 0];
for ($i = 0; $i < 1023; ++$i) {
    $source['key' . $i] = $i;
}
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $copy = $source;
    $copy['anchor'] = $i;
    unset($copy);
}
echo (hrtime(true) - $t) / $n, "\n";
