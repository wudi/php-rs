<?php
// iters: 200000
function unpackSum($a, $b, $c, $d, $e, $f, $g, $h) {
    return $a + $b + $c + $d + $e + $f + $g + $h;
}
function timeUnpack($mode, $count) {
    $args = [1, 2, 3, 4, 5, 6, 7, 8];
    $sum = 0;
    $start = hrtime(true);
    if ($mode === 'list') {
        for ($i = 0; $i < $count; ++$i) {
            $sum += unpackSum(...$args);
        }
    } elseif ($mode === 'temporary') {
        for ($i = 0; $i < $count; ++$i) {
            $sum += unpackSum(...[$i, 2, 3, 4, 5, 6, 7, 8]);
        }
    } else {
        throw new InvalidArgumentException($mode);
    }
    $elapsed = hrtime(true) - $start;
    $expected = $mode === 'list' ? 36 * $count : intdiv($count * ($count - 1), 2) + 35 * $count;
    if ($sum !== $expected) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $count;
}
$mode = $argv[1] ?? 'list';
timeUnpack($mode, 800);
echo timeUnpack($mode, 200000), "\n";
