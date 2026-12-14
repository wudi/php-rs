<?php
// iters: 400000
#[AllowDynamicProperties]
class DynamicRecord {}
$mode = $argv[1] ?? 'read';
$record = str_starts_with($mode, 'std') ? new stdClass : new DynamicRecord;
$record->value = 7;
$n = 400000;
$sum = 0;
if ($mode === 'read' || $mode === 'std-read' || $mode === 'reference') {
    if ($mode === 'reference') $alias =& $record->value;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $record->value;
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n * 7;
} elseif ($mode === 'std-write') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $record->value = $i;
    }
    $elapsed = hrtime(true) - $start;
    $sum = $record->value;
    $expected = $n - 1;
} elseif ($mode === 'string' || $mode === 'array') {
    $source = $mode === 'array' ? [1, 2] : str_repeat('x', 32);
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $record->value = $source;
    }
    $elapsed = hrtime(true) - $start;
    $sum = (int) ($record->value === $source);
    $expected = 1;
} elseif ($mode === 'temporary') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $record->value = $i + 1;
    }
    $elapsed = hrtime(true) - $start;
    $sum = $record->value;
    $expected = $n;
} elseif ($mode === 'coalesce') {
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $record->value ?? 10;
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n * 7;
} else {
    throw new InvalidArgumentException($mode);
}
if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
echo $elapsed / $n, "\n";
