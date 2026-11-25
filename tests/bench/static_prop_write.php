<?php
// iters: 1000000
class StaticWriteTarget { public static int $value = 0; }
$n = 1000000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    StaticWriteTarget::$value = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
