<?php
// iters: 100000
$n = 100000;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $array = [];
    $array['first'] = $i;
    $array['second'] = $i;
    unset($array);
}
echo (hrtime(true) - $t) / $n, "\n";
