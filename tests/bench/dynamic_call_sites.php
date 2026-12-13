<?php
// iters: 120000
// Each instruction alternates between two global functions in the same loop.
function firstTarget($v) { return $v + 1; }
function secondTarget($v) { return $v - 1; }
function thirdTarget($v) { return $v + 2; }
function fourthTarget($v) { return $v - 2; }

function timeAlternatingSites($a, $b, $count) {
    $sum = 0;
    $start = hrtime(true);
    for ($i = 0; $i < $count; $i++) {
        $f = $a[$i & 3];
        $g = $b[$i & 3];
        $sum += $f($i) + $g($i);
    }
    $elapsed = hrtime(true) - $start;
    if ($sum !== $count * ($count - 1)) {
        throw new LogicException("Unexpected sum $sum");
    }
    return $elapsed / $count;
}

$a = ['firstTarget', 'secondTarget', 'firstTarget', 'secondTarget'];
$b = ['thirdTarget', 'fourthTarget', 'thirdTarget', 'fourthTarget'];
timeAlternatingSites($a, $b, 800);
echo timeAlternatingSites($a, $b, 120000), "\n";
