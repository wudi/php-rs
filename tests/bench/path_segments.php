<?php
// Time splitting a field path, optionally removing each visited segment
// while the by-value iterator retains the original array.
function measurePath(string $mode, int $n) {
    $input = $mode === 'nested' ? 'order.items.amount' : 'amount';
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'split') {
        for ($i = 0; $i < $n; ++$i) {
            $parts = explode('.', $input);
            $sum += strlen($parts[0]);
        }
    } else {
        for ($i = 0; $i < $n; ++$i) {
            $parts = explode('.', $input);
            foreach ($parts as $key => $part) {
                unset($parts[$key]);
                $sum += strlen($part);
            }
            $sum += count($parts);
        }
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== ($mode === 'nested' ? 16 : 6) * $n) {
        throw new LogicException("Unexpected path result $sum");
    }
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'single';
measurePath($mode, 1000);
echo measurePath($mode, 40000), "\n";
