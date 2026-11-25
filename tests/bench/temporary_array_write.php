<?php
// iters: 1000000
function temporary_write_target() { return [0]; }
$n = 1000000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    temporary_write_target()[0] = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
