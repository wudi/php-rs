<?php
// iters: 250000
// Argument expressions leave the enclosing call pending until the last send.
function preparedSum($left, $right, $extra = 2) {
    return $left + $right + $extra;
}
$n = 250000;
$sum = 0;
$mode = $argv[1] ?? 'user';
if ($mode === 'user') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += preparedSum($i, $i + 1);
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n * ($n + 2);
} elseif ($mode === 'dynamic') {
    $fn = 'preparedSum';
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $fn($i, $i + 1);
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n * ($n + 2);
} elseif ($mode === 'builtin') {
    $text = 'hello';
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += strpos($text, 'l', $i & 1);
    }
    $elapsed = hrtime(true) - $start;
    $expected = 2 * $n;
} elseif ($mode === 'nested') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += strspn(strtolower('ABCD'), 'abc');
    }
    $elapsed = hrtime(true) - $start;
    $expected = 3 * $n;
} else {
    throw new InvalidArgumentException($mode);
}
if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
echo $elapsed / $n, "\n";
