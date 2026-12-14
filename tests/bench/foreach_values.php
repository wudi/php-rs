<?php
// iters: 500000
// Each pass reuses the same array, including its keys and shared values.
class LoopValue { public int $number = 1; }
$mode = $argv[1] ?? 'array';
$size = $mode === 'short' ? 5 : 1000;
$rounds = intdiv(500000, $size);
$value = match ($mode) {
    'object' => new LoopValue,
    'array', 'short' => [1],
    default => throw new InvalidArgumentException($mode),
};
$rows = array_fill(0, $size, $value);
$sum = 0;
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) {
    foreach ($rows as $key => $row) {
        $sum += $key;
    }
}
$elapsed = hrtime(true) - $start;
if ($sum !== $rounds * intdiv($size * ($size - 1), 2) || $row !== $value) {
    throw new LogicException("Unexpected result $sum");
}
echo $elapsed / ($rounds * $size), "\n";
