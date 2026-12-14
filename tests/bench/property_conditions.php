<?php
// iters: 400000
class ConditionRow {
    public bool $enabled = true;
    public array $items = [1, null, 0, 2];
}
$row = new ConditionRow;
$mode = $argv[1] ?? 'branch';
$n = 400000;
$count = 0;
if ($mode === 'branch') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        if ($row->enabled) ++$count;
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n;
} elseif ($mode === 'strict') {
    $other = true;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        if ($row->enabled === $other) ++$count;
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n;
} elseif ($mode === 'isset') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        if (isset($row->items[$i & 3])) ++$count;
    }
    $elapsed = hrtime(true) - $start;
    $expected = intdiv($n * 3, 4);
} else {
    throw new InvalidArgumentException($mode);
}
if ($count !== $expected) throw new LogicException("Unexpected count $count");
echo $elapsed / $n, "\n";
