<?php
$mode = $argv[1];
$keys = $argv[2];
$rows = [];
for ($i = 0; $i < 200; ++$i) {
    $key = $keys === 'packed' ? $i : 'row-' . $i;
    $rows[$key] = ['active' => $i % 5 !== 0, 'amount' => ($i % 100) * 1.5, 'kind' => $i % 3 ? 'a' : 'b'];
}
$test = match ($mode) {
    'plain' => null,
    'field' => fn($r) => $r['active'],
    'both', 'mixed' => fn($r) => $r['active'] && $r['amount'] >= 15.0,
    'either' => fn($r) => $r['kind'] === 'b' || $r['amount'] < 50.0,
    'typed' => fn(array $r): bool => $r['active'] && $r['amount'] >= 15.0,
    'key' => fn($r, $k) => $k !== 5 && $r['active'],
};
if ($mode === 'mixed') $rows[$keys === 'packed' ? 1 : 'row-1']['amount'] = '1.5';
$flags = $test === null || $mode === 'field' ? 0 : ARRAY_FILTER_USE_BOTH;
$n = 600;
for ($i = 0; $i < 16; ++$i) array_filter($rows, $test, $flags);
$sum = 0;
$start = hrtime(true);
for ($i = 0; $i < $n; ++$i) {
    $out = array_filter($rows, $test, $flags);
    $sum += count($out);
}
$ns = (hrtime(true) - $start) / (count($rows) * $n);
echo $sum, '-', crc32(serialize($out)), ' ', $ns, "\n";
