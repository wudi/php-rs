<?php
// iters: 200000
// Argument evaluation keeps the outer call open across a second invocation.
function combineSlots($first, $second, $bias = 1) {
    $sum = $first + $second;
    return $sum + $bias;
}
$combine = 'combineSlots';
$n = 200000;
$sum = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $sum += $combine($i, $combine($i, 2));
}
$elapsed = hrtime(true) - $t;
if ($sum !== $n * ($n + 3)) {
    throw new LogicException("Unexpected sum $sum");
}
echo $elapsed / $n, "\n";
