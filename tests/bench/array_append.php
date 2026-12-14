<?php
// iters: 100000
// Each iteration constructs a fresh array. Timings are ns per result array.
function buildRows($mode, $n) {
    $values = range(0, 31);
    $expected = $values;
    if ($mode === 'holes') {
        unset($values[0], $values[3], $values[12], $values[31]);
        $expected = array_values($values);
    } elseif ($mode === 'mixed') {
        $values = ['first' => 10, 6 => 20, 'second' => 30, 9 => 40];
        $expected = ['first' => 10, 20, 'second' => 30, 40];
    } elseif ($mode === 'prefix') {
        $expected = array_merge([-1], $values, [32]);
    } elseif ($mode === 'temporary') {
        $expected = range(1, 32);
    }
    $start = hrtime(true);
    switch ($mode) {
        case 'local':
            for ($i = 0; $i < $n; ++$i) {
                $out = [];
                foreach ($values as $item) $out[] = $item;
            }
            break;
        case 'temporary':
            for ($i = 0; $i < $n; ++$i) {
                $out = [];
                foreach ($values as $item) $out[] = $item + 1;
            }
            break;
        case 'prefix':
            for ($i = 0; $i < $n; ++$i) $out = [-1, ...$values, 32];
            break;
        case 'packed':
        case 'holes':
        case 'mixed':
            for ($i = 0; $i < $n; ++$i) $out = [...$values];
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($out !== $expected) throw new LogicException("Unexpected array for $mode");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'local';
buildRows($mode, 200);
echo buildRows($mode, 100000), "\n";
