<?php
// Per input row, including construction of the result array.
function timeMap(string $mode, int $reps) {
    $a = range(1, 128);
    $b = range(129, 256);
    $inc = static fn($x) => $x + 1;
    $add = static fn($x, $y) => $x + $y;
    $start = hrtime(true);
    for ($i = 0; $i < $reps; ++$i) {
        $result = match ($mode) {
            'single' => array_map($inc, $a),
            'pair' => array_map($add, $a, $b),
            'zip' => array_map(null, $a, $b),
            default => throw new InvalidArgumentException("Unknown mapping mode"),
        };
    }
    $elapsed = hrtime(true) - $start;
    if (count($result) !== count($a)) throw new LogicException("Unexpected row count");
    foreach ($a as $i => $x) {
        $expected = match ($mode) {
            'single' => $x + 1,
            'pair' => $x + $b[$i],
            'zip' => [$x, $b[$i]],
        };
        if ($result[$i] !== $expected) throw new LogicException("Unexpected mapped value");
    }
    return $elapsed / ($reps * count($a));
}
$mode = $argv[1] ?? 'pair';
timeMap($mode, 20);
echo timeMap($mode, 500), "\n";
