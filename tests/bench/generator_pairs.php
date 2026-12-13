<?php
// iters: 50000
function itemPairs($items) {
    foreach ($items as $key => $value) yield $key => $value;
    return [$key, $value];
}
function relayPairs($items) {
    return yield from $items;
}
$items = range(1, 50000);
$stream = itemPairs($items);
$depth = (int)($argv[1] ?? 3);
for ($i = 0; $i < $depth; ++$i) $stream = relayPairs($stream);
$total = 0;
$t = hrtime(true);
foreach ($stream as $key => $value) $total += $key + $value;
$elapsed = hrtime(true) - $t;
if ($total !== 2500000000 || $stream->getReturn() !== [49999, 50000]) {
    throw new LogicException("Unexpected stream result");
}
echo $elapsed / count($items), "\n";
