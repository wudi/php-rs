<?php
// iters: 250000
function applyScale($value, $rate, $offset) {
    $value *= $rate;
    $value += $offset;
    return $value;
}
function scaledTotal($value, $rate) {
    return applyScale($value, $rate, 0.25) - 1;
}
function measureNumbers($mode, $n) {
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'predicate') {
        for ($i = 0; $i < $n; ++$i) $sum += $i < 100000.5;
        $expected = min($n, 100001);
    } elseif ($mode === 'branch') {
        for ($i = 0; $i < $n; ++$i) {
            if ($i < 100000.5) $sum += 1.25;
            else $sum -= 0.5;
        }
        $expected = min($n, 100001) * 1.25 - max(0, $n - 100001) * 0.5;
    } elseif ($mode === 'integer') {
        for ($i = 0; $i < $n; ++$i) $sum += applyScale($i, 3, 1);
        $expected = $n * ($n - 1) / 2 * 3 + $n;
    } else {
        for ($i = 0; $i < $n; ++$i) $sum += scaledTotal($i, 1.5);
        $expected = $n * ($n - 1) * 0.75 - $n * 0.75;
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'nested';
for ($i = 0; $i < 40; ++$i) measureNumbers($mode, 100);
echo measureNumbers($mode, 250000), "\n";
