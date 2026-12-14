<?php
// iters: 500000
// Numeric keys in a mixed table use the hash index, including negative keys.
$mode = $argv[1] ?? 'lookup';
$n = 500000;
$row = ['name' => 'test', -2 => 1, -1 => 2, 0 => 3, 1 => 4];
$sum = 0;
if ($mode === 'lookup') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $row[($i & 3) - 2];
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== intdiv($n, 4) * 10) throw new LogicException('Wrong sum');
} elseif ($mode === 'indexed') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $row[($i & 3) - 2] = $i;
    }
    $elapsed = hrtime(true) - $start;
    if ($row !== ['name' => 'test', -2 => $n - 4, -1 => $n - 3, 0 => $n - 2, 1 => $n - 1]) {
        throw new LogicException('Wrong values');
    }
} else {
    throw new InvalidArgumentException($mode);
}
echo $elapsed / $n, "\n";
