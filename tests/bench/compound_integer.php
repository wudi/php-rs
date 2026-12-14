<?php
// iters: 1000000
$n = 1000000;
$sum = 0;
$mode = $argv[1] ?? 'local';
if ($mode === 'local') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $i;
    }
    $elapsed = hrtime(true) - $start;
    $expected = intdiv($n * ($n - 1), 2);
} elseif ($mode === 'temporary') {
    $start = hrtime(true);
    for ($i = $n; $i > 0; --$i) {
        $sum -= $i & 7;
    }
    $elapsed = hrtime(true) - $start;
    $expected = -intdiv($n, 8) * 28;
} elseif ($mode === 'mixed') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += 0.5;
        $sum *= -1;
    }
    $elapsed = hrtime(true) - $start;
    $expected = 0.0;
} else {
    throw new InvalidArgumentException($mode);
}
if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
echo $elapsed / $n, "\n";
