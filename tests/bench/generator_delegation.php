<?php
// Run with "array" or "yield" and a delegation depth.
function streamValues($items, $array) {
    if ($array) {
        yield from $items;
        return;
    }
    foreach ($items as $value) {
        yield $value;
        yield 2;
        yield $value;
        yield 4;
    }
}
function relayValues($inner) {
    yield from $inner;
}

$array = ($argv[1] ?? "yield") === "array";
$depth = (int)($argv[2] ?? 3);
$items = range(1, 50000);
$stream = streamValues($items, $array);
for ($i = 0; $i < $depth; ++$i) {
    $stream = relayValues($stream);
}
$t = hrtime(true);
$total = 0;
foreach ($stream as $value) {
    $total += $value;
}
$elapsed = hrtime(true) - $t;
if ($total !== ($array ? 1250025000 : 2500350000)) {
    throw new RuntimeException("Unexpected generator sum: " . $total);
}
echo $elapsed / ($array ? 50000 : 200000), "\n";
