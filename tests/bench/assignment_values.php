<?php
// iters: 250000
class AssignmentTarget {
    public static $current;
}
function timeAssignments($mode, $n) {
    $lines = ['first', 'other'];
    $rows = [[1, 2], [3, 4]];
    $sum = 0;
    $start = hrtime(true);
    switch ($mode) {
        case 'string':
            for ($i = 0; $i < $n; ++$i) {
                if (($line = $lines[$i & 1]) !== null) {
                    $sum += strlen($line);
                }
            }
            $expected = 5 * $n;
            break;
        case 'array':
            for ($i = 0; $i < $n; ++$i) {
                if (($row = $rows[$i & 1]) !== null) {
                    $sum += $row[0];
                }
            }
            $expected = 2 * $n;
            break;
        case 'count':
            for ($i = 0; $i < $n; ++$i) {
                $sum += count($rows[$i & 1]);
            }
            $expected = 2 * $n;
            break;
        case 'overwrite':
            for ($i = 0; $i < $n; ++$i) {
                $row = $rows[$i & 1];
                $sum += $row[0];
            }
            $expected = 2 * $n;
            break;
        case 'static':
            for ($i = 0; $i < $n; ++$i) {
                AssignmentTarget::$current = $i;
            }
            $sum = AssignmentTarget::$current;
            $expected = $n - 1;
            break;
        default:
            throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $expected) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'string';
// Exercise function entry as well as the loop before timing compiled code.
for ($warm = 0; $warm < 40; ++$warm) {
    timeAssignments($mode, 20);
}
echo timeAssignments($mode, 250000), "\n";
