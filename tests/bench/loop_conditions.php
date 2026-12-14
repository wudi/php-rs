<?php
// iters: 1000000
// Measure each condition with the same loop body and exactly n visits.
function countVisits(string $mode, int $n) {
    $visits = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'up':
            for ($i = 0; $i < $n; ++$i) ++$visits;
            break;
        case 'inclusive':
            for ($i = 1; $i <= $n; $i++) ++$visits;
            break;
        case 'down':
            for ($i = $n; $i > 0; --$i) ++$visits;
            break;
        case 'lower':
            $limit = 1;
            for ($i = $n; $i >= $limit; $i--) ++$visits;
            break;
        case 'tail':
            $i = $n;
            do {
                ++$visits;
                --$i;
            } while ($i > 0);
            break;
        case 'forward':
            for ($i = 0; $i < $n; ++$i) {
                ++$visits;
                if ($visits < $n) continue;
                if ($visits !== $n) throw new LogicException('Unexpected final visit');
            }
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($visits !== $n) throw new LogicException('Unexpected visit count');
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'down';
countVisits($mode, 100);
echo countVisits($mode, 1000000), "\n";
