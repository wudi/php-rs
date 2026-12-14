<?php
// iters: 500000
class NumberHolder { public int $number = 0; }
$o = new NumberHolder;
$n = 500000;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $o->number = $i + 1;
}
$elapsed = hrtime(true) - $start;
if ($o->number !== $n) throw new LogicException('Unexpected property value');
echo $elapsed / $n, "\n";
