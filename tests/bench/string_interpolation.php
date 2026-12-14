<?php
// iters: 500000
$n = 500000;
$label = "item";
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $text = "[$label:$i]";
}
$elapsed = hrtime(true) - $start;
if ($text !== '[item:499999]') throw new LogicException('Unexpected interpolation');
echo $elapsed / $n, "\n";
