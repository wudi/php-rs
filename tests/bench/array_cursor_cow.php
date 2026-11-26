<?php
// iters: 100000
// Keep a remap on an empty table so each COW copies only the cursor buffer.
$n = 100000;
$source = range(0, 127);
array_splice($source, 0);
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $copy = $source;
    $copy[] = $i;
    unset($copy);
}
echo (hrtime(true) - $t) / $n, "\n";
