<?php
// iters: 2000000
$n = 2000000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
}
echo (hrtime(true) - $t) / $n, "\n";
