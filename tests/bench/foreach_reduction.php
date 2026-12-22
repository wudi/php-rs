<?php
// iters: 1000000
// Use the same loop for integer batches, early exits to normal dispatch and misses.
$mode = $argv[1] ?? 'packed';
$size = $mode === 'short' ? 2 : 1000;
$items = range(1, $size);
switch ($mode) {
    case 'packed':
    case 'short':
        break;
    case 'sparse':
        for ($i = 0; $i < $size; $i += 4) unset($items[$i]);
        break;
    case 'hash':
        $items['last'] = 17;
        unset($items[1]);
        break;
    case 'mixed':
        $items[499] = '500';
        break;
    case 'double':
        $items[0] = 1.5;
        break;
    case 'strings':
        $items = array_map('strval', $items);
        break;
    default:
        throw new InvalidArgumentException($mode);
}
$count = count($items);
$rounds = intdiv(1000000, $count);
$expected = array_sum($items) * $rounds;
$last = end($items);
$sum = 0;
$start = hrtime(true);
for ($i = 0; $i < $rounds; ++$i) {
    foreach ($items as $value) $sum += $value;
}
$elapsed = hrtime(true) - $start;
if ($sum !== $expected || $value !== $last) throw new LogicException($mode);
echo $elapsed / ($rounds * $count), "\n";
