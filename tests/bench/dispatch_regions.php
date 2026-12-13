<?php
// iters: 250000
function selectBucket($n) {
    switch (true) {
        case $n < 2: return 1;
        case $n < 4: return 2;
        case $n < 6: return 3;
        default: return 4;
    }
}
function lookupTag($s) {
    return match ($s) {
        'green' => 1, 'blue' => 2, 'orange' => 3, 'red' => 4, default => 0,
    };
}
function consumeField($v) { return $v + 1; }
function readField($a, $key) { return consumeField($a[$key]); }
function sizesOf($a, $s) { return count($a) + strlen($s); }
function measureDispatch($mode, $n) {
    $row = ['x' => 4, 'y' => 6];
    $tags = ['green', 'blue', 'orange', 'red'];
    $sum = 0;
    $t = hrtime(true);
    if ($mode === 'branch') {
        for ($i = 0; $i < $n; ++$i) $sum += selectBucket($i & 7);
        $expected = $n * 5 / 2;
    } elseif ($mode === 'match') {
        for ($i = 0; $i < $n; ++$i) $sum += lookupTag($tags[$i & 3]);
        $expected = $n * 5 / 2;
    } elseif ($mode === 'send') {
        for ($i = 0; $i < $n; ++$i) $sum += readField($row, 'x');
        $expected = $n * 5;
    } else {
        for ($i = 0; $i < $n; ++$i) $sum += sizesOf($row, 'abc');
        $expected = $n * 5;
    }
    $elapsed = hrtime(true) - $t;
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'branch';
measureDispatch($mode, 800);
echo measureDispatch($mode, 250000), "\n";
