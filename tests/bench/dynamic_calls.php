<?php
// iters: 200000
function scorePlus($value) { return $value + 1; }
function scoreLess($value) { return $value - 1; }

function timeDynamicCalls($mode, $count) {
    $targets = match ($mode) {
        'alternate' => ['scorePlus', 'scoreLess'],
        'case' => ['scorePlus', '\\SCOREPLUS'],
        'stable' => ['scorePlus', 'scorePlus'],
    };
    $sum = 0;
    $start = hrtime(true);
    for ($i = 0; $i < $count; ++$i) {
        $fn = $targets[$i & 1];
        $sum += $fn($i);
    }
    $elapsed = hrtime(true) - $start;
    $expected = intdiv($count * ($count - 1), 2);
    $expected += $mode === 'alternate' ? ($count & 1) : $count;
    if ($sum !== $expected) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $count;
}
$mode = $argv[1] ?? 'stable';
timeDynamicCalls($mode, 800);
echo timeDynamicCalls($mode, 200000), "\n";
