<?php
// Exercise pointer identity, equal bytes in distinct buffers, misses and
// keys that need hashing on every lookup. Keep binary bytes in each key.
$mode = $argv[1] ?? 'equal';
$size = (int)($argv[2] ?? 6);
if ($size < 3) throw new InvalidArgumentException();
$stored = "k\0" . str_repeat("\xff", $size - 2);
$row = ['id' => 1, $stored => 7, 'other' => 9];
$source = '@' . $stored;
$key = match ($mode) {
    'shared' => $stored,
    'equal', 'fresh' => substr($source, 1),
    'miss' => substr($stored, 0, -1) . 'x',
    default => throw new InvalidArgumentException(),
};
$n = 300000;
$sum = 0;
$start = hrtime(true);
if ($mode === 'fresh') {
    for ($i = 0; $i < $n; ++$i) $sum += $row[substr($source, 1)] ?? 0;
} else {
    for ($i = 0; $i < $n; ++$i) $sum += $row[$key] ?? 0;
}
$elapsed = hrtime(true) - $start;
if ($sum !== ($mode === 'miss' ? 0 : 7 * $n)) throw new LogicException();
echo $sum, ' ', $elapsed / $n, "\n";
