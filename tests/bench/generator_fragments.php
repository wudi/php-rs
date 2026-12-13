<?php
// Alternate an executed expression with a plain yield through template-like relays.
function fragments($n) {
    for ($i = 0; $i < $n; ++$i) {
        yield $i + 1;
        yield ',';
    }
    return $n;
}
function relayFragments($source) {
    return yield from $source;
}
$n = 30000;
$depth = (int)($argv[1] ?? 6);
$stream = fragments($n);
for ($i = 0; $i < $depth; ++$i) $stream = relayFragments($stream);
$total = 0;
$start = hrtime(true);
foreach ($stream as $part) $total += $part === ',' ? 1 : $part;
$elapsed = hrtime(true) - $start;
if ($total !== $n * ($n + 3) / 2 || $stream->getReturn() !== $n) {
    throw new LogicException("Unexpected stream result");
}
echo $elapsed / ($n * 2), "\n";
