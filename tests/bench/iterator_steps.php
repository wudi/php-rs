<?php
// Reuse each iterator so setup does not dominate the fetch cost.
function values($it) {
    $sum = 0;
    foreach ($it as $value) $sum += $value;
    return $sum;
}

function keys_and_values($it) {
    $sum = 0;
    foreach ($it as $key => $value) $sum += $key + $value;
    return $sum;
}

$mode = $argv[1] ?? 'dense';
$n = (int)($argv[2] ?? 4096);
$rounds = max(1, intdiv(524288, $n));
$data = range(1, $n);
if ($mode === 'sparse') {
    for ($i = 1; $i < $n; $i += 4) unset($data[$i]);
} elseif ($mode === 'strings') {
    $data = array_combine(array_map(fn($i) => "k$i", $data), $data);
}
$it = match ($mode) {
    'dense', 'sparse', 'strings', 'keyed' => new ArrayIterator($data),
    'view' => (new ArrayObject($data))->getIterator(),
    'array' => $data,
    default => throw new InvalidArgumentException($mode),
};
$scan = $mode === 'keyed' ? 'keys_and_values' : 'values';
$expected = array_sum($data);
if ($mode === 'keyed') $expected += array_sum(array_keys($data));
$total = 0;
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) $total += $scan($it);
$elapsed = hrtime(true) - $start;
if ($total !== $expected * $rounds) throw new LogicException('iterator checksum');
echo $total, ' ', $elapsed / (count($data) * $rounds), "\n";
