<?php
// iters: 1000000
$values = ['amount' => 0, 'unit' => 's'];
$n = 1000000;
$t = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $values['amount'] = $i;
}
$elapsed = hrtime(true) - $t;
if ($values !== ['amount' => $n - 1, 'unit' => 's']) {
    throw new LogicException('Unexpected array contents');
}
echo $elapsed / $n, "\n";
