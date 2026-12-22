<?php
// iters: 400000
function measureBooleanDispatch($mode, $n) {
    $sum = 0;
    $left = 1;
    $right = 'run';
    $absent = '0';
    $start = hrtime(true);
    switch ($mode) {
        case 'and':
            for ($i = 0; $i < $n; ++$i) {
                if ($left && $right) ++$sum;
            }
            $expected = $n;
            break;
        case 'or':
            for ($i = 0; $i < $n; ++$i) {
                if ($left || $absent) ++$sum;
            }
            $expected = $n;
            break;
        case 'not':
            for ($i = 0; $i < $n; ++$i) {
                if (!$absent) ++$sum;
            }
            $expected = $n;
            break;
        case 'predicates':
            for ($i = 0; $i < $n; ++$i) {
                if (($i !== $left && is_string($right)) || $i === 1) ++$sum;
            }
            $expected = $n;
            break;
        case 'negated':
            for ($i = 0; $i < $n; ++$i) {
                $test = !is_string($i) && $absent === '0';
                if ($test) ++$sum;
            }
            $expected = $n;
            break;
        case 'mixed':
            for ($i = 0; $i < $n; ++$i) {
                if (($i & 1) && !($i & 2)) ++$sum;
            }
            $expected = intdiv($n, 4);
            break;
        case 'value':
            for ($i = 0; $i < $n; ++$i) {
                $test = $left && $right;
                $sum += (int) $test;
            }
            $expected = $n;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'and';
measureBooleanDispatch($mode, 400);
echo measureBooleanDispatch($mode, 400000), "\n";
