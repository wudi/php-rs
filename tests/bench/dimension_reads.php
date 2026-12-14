<?php
// iters: 400000
$mode = $argv[1] ?? 'packed';
$n = 400000;
$sum = 0;
if ($mode === 'packed') {
    $row = [1, 2, 3, 4, 5, 6, 7, 8];
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $value = $row[$i & 7];
        $sum += $value;
    }
    $elapsed = hrtime(true) - $start;
    $expected = intdiv($n, 8) * 36;
} elseif ($mode === 'hash' || $mode === 'references') {
    $row = ['first' => 1, 'second' => 2, 'third' => 3, 'last' => 4];
    $key = 'third';
    if ($mode === 'references') {
        $source =& $row;
        $index =& $key;
    }
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $value = $row[$key];
        $sum += $value;
    }
    $elapsed = hrtime(true) - $start;
    $expected = $n * 3;
} elseif ($mode === 'isset' || $mode === 'empty' || $mode === 'coalesce') {
    $row = [1, null, 3, 0, 5, null, 7, 8];
    unset($row[2]);
    if ($mode === 'isset') {
        $start = hrtime(true);
        for ($i = 0; $i < $n; ++$i) {
            if (isset($row[$i & 7])) ++$sum;
        }
        $elapsed = hrtime(true) - $start;
        $expected = intdiv($n, 8) * 5;
    } elseif ($mode === 'empty') {
        $start = hrtime(true);
        for ($i = 0; $i < $n; ++$i) {
            if (empty($row[$i & 7])) ++$sum;
        }
        $elapsed = hrtime(true) - $start;
        $expected = intdiv($n, 8) * 4;
    } else {
        $start = hrtime(true);
        for ($i = 0; $i < $n; ++$i) {
            $sum += $row[$i & 7] ?? 2;
        }
        $elapsed = hrtime(true) - $start;
        $expected = intdiv($n, 8) * 27;
    }
} elseif ($mode === 'nested') {
    $row = [['id' => 1], ['id' => 2], ['id' => 3], ['id' => 4]];
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $sum += $row[$i & 3]['id'];
    }
    $elapsed = hrtime(true) - $start;
    $expected = intdiv($n, 4) * 10;
} else {
    throw new InvalidArgumentException($mode);
}
if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
echo $elapsed / $n, "\n";
