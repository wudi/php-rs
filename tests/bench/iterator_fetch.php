<?php
// iters: 100000
$items = range(1, 100000);
$it = new ArrayIterator($items);
$t = hrtime(true);
$total = 0;
foreach ($it as $value) {
    $total += $value;
}
$elapsed = hrtime(true) - $t;
if ($total !== 5000050000) {
    throw new RuntimeException("Unexpected iterator sum: " . $total);
}
echo $elapsed / count($items), "\n";
