<?php
// The total and last row must survive both normal completion and a side exit.
function sum_rows($rows, $count) {
    $total = 0;
    for ($i = 0; $i < $count; ++$i) {
        $row = $rows[$i];
        $total += $row[0];
        $total += $row[1];
    }
    return $total + $row[1];
}

$mode = $argv[1] ?? 'packed';
$count = (int)($argv[2] ?? 4096);
$passes = max(1, intdiv(262144, $count));
$rows = [];
for ($i = 0; $i < $count; ++$i) {
    $value = $i + 1;
    $rows[] = match ($mode) {
        'packed' => [$i, $value],
        'last' => [$i, $i === $count - 1 ? (string)$value : $value],
        'periodic' => [$i, ($i & 15) === 15 ? (string)$value : $value],
        'mixed' => [$i, $value, 'active' => true],
        default => throw new InvalidArgumentException($mode),
    };
}
$sum = 0;
$start = hrtime(true);
for ($pass = 0; $pass < $passes; ++$pass) $sum += sum_rows($rows, $count);
$elapsed = hrtime(true) - $start;
if ($sum !== $passes * ($count * $count + $count)) throw new LogicException();
echo $sum, ' ', $elapsed / ($passes * $count), "\n";
