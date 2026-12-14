<?php
// iters: 200000
$mode = $argv[1] ?? 'nested';
$n = 200000;
$row = ['fields' => ['count' => 0, 'ready' => true], 'count' => 0];
$start = hrtime(true);
if ($mode === 'nested') {
    for ($i = 0; $i < $n; ++$i) ++$row['fields']['count'];
} elseif ($mode === 'assign') {
    for ($i = 0; $i < $n; ++$i) $row['fields']['ready'] = $i;
} elseif ($mode === 'direct') {
    for ($i = 0; $i < $n; ++$i) $row['count']++;
} elseif ($mode === 'result') {
    $sum = 0;
    for ($i = 0; $i < $n; ++$i) $sum += $row['fields']['count']++;
} else {
    throw new InvalidArgumentException($mode);
}
$elapsed = hrtime(true) - $start;
$ok = match ($mode) {
    'direct' => $row['count'] === $n,
    'assign' => $row['fields']['ready'] === $n - 1,
    'result' => $sum === intdiv($n * ($n - 1), 2) && $row['fields']['count'] === $n,
    default => $row['fields']['count'] === $n,
};
if (!$ok) throw new LogicException('Unexpected counter value');
echo $elapsed / $n, "\n";
