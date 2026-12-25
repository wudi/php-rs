<?php
// Vary both the consuming opcode and the row. A row change prevents
// loop-invariant array specialization from hiding interpreter costs.
$mode = $argv[1] ?? 'add';
$kind = $argv[2] ?? 'packed';
$key = $kind === 'packed' ? 1 : 'price';
$rows = [];
for ($i = 0; $i < 64; ++$i) {
    $rows[] = $kind === 'packed' ? [0, $i + 1, 2] : ['id' => 0, 'price' => $i + 1, 'tax' => 2];
}
$n = 320000;
$sum = 0;
$start = hrtime(true);
switch ($mode) {
    case 'add':
        for ($i = 0; $i < $n; ++$i) {
            $row = $rows[$i & 63];
            $sum += $row[$key];
        }
        break;
    case 'assign':
        for ($i = 0; $i < $n; ++$i) {
            $row = $rows[$i & 63];
            $value = $row[$key];
            $sum += $value;
        }
        break;
    case 'hit':
    case 'miss':
        if ($mode === 'miss') $key = $kind === 'packed' ? 3 : 'missing';
        for ($i = 0; $i < $n; ++$i) {
            $row = $rows[$i & 63];
            $sum += $row[$key] ?? 2;
        }
        break;
    default:
        throw new InvalidArgumentException($mode);
}
$elapsed = hrtime(true) - $start;
if ($sum !== ($mode === 'miss' ? 2 * $n : intdiv($n * 65, 2))) throw new LogicException();
echo $sum, ' ', $elapsed / $n, "\n";
