<?php
// iters: 200000
$map = new WeakMap;
$key = new stdClass;
$map[$key] = 0;
$n = 200000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $map[$key] = $map[$key] + 1;
}
echo (hrtime(true) - $t) / $n, "\n";
