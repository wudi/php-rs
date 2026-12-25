<?php
// Each row has a distinct price. Some rows place it in another bucket.
function by_name($rows, $count, $_key) {
    $sum = 0;
    for ($i = 0; $i < $count; ++$i) {
        $row = $rows[$i];
        $sum += $row['price'];
    }
    return $sum;
}

function by_key($rows, $count, $key) {
    $sum = 0;
    for ($i = 0; $i < $count; ++$i) {
        $row = $rows[$i];
        $sum += $row[$key];
    }
    return $sum;
}

function repeated($rows, $count, $key) {
    $sum = 0;
    for ($i = 0; $i < $count; ++$i) {
        $row = $rows[$i];
        $sum += $row[$key];
        $sum += $row[$key];
        $sum += $row[$key];
        $sum += $row[$key];
    }
    return $sum;
}

$mode = $argv[1] ?? 'literal';
$count = (int)($argv[2] ?? 4096);
$passes = max(1, intdiv(262144, $count));
$key = $mode === 'numeric' ? '1' : 'price';
$scan = match ($mode) {
    'literal' => 'by_name',
    'variable', 'periodic', 'numeric' => 'by_key',
    'repeat' => 'repeated',
    default => throw new InvalidArgumentException($mode),
};
$rows = [];
for ($i = 0; $i < $count; ++$i) {
    $value = $mode === 'periodic' && ($i & 15) === 15 ? (string)($i + 1) : $i + 1;
    $rows[] = $i & 1 ? ['id' => $i, $key => $value] : [$key => $value, 'id' => $i];
}
$sum = 0;
$start = hrtime(true);
for ($pass = 0; $pass < $passes; ++$pass) {
    $sum += $scan($rows, $count, $key);
}
$elapsed = hrtime(true) - $start;
$expected = $passes * intdiv($count * ($count + 1), 2) * ($mode === 'repeat' ? 4 : 1);
if ($sum !== $expected) throw new LogicException();
echo $sum, ' ', $elapsed / ($passes * $count), "\n";
