<?php
// iters: 200000
// Time construction separately from repeated destructuring of the same array.
$mode = $argv[1] ?? 'packed';
$n = 200000;
if ($mode === 'packed') {
    $t = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $row = [$i, $i + 1, $i + 2, $i + 3];
    }
    $elapsed = hrtime(true) - $t;
    $ok = $row === [$n - 1, $n, $n + 1, $n + 2];
} elseif ($mode === 'mixed') {
    $t = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $row = ['name' => $i, 'value' => $i + 1, 4 => $i + 2, $i + 3];
    }
    $elapsed = hrtime(true) - $t;
    $ok = $row === ['name' => $n - 1, 'value' => $n, 4 => $n + 1, 5 => $n + 2];
} elseif ($mode === 'list') {
    $row = [11, 12, 13, 14];
    $sum = 0;
    $t = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        [$a, $b, $c, $d] = $row;
        $sum += $a + $b + $c + $d;
    }
    $elapsed = hrtime(true) - $t;
    $ok = $sum === 50 * $n;
} else {
    throw new InvalidArgumentException($mode);
}
if (!$ok) {
    throw new LogicException('Unexpected array result');
}
echo $elapsed / $n, "\n";
