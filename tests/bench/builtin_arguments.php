<?php
// iters: 250000
function comparePart($s, $part, $offset, $len, $fold) {
    return substr_compare($s, $part, $offset, $len, $fold);
}
function measureBuiltins($mode, $s, $n) {
    $sum = 0;
    $t = hrtime(true);
    if ($mode === 'prefix') {
        for ($i = 0; $i < $n; ++$i) $sum += str_starts_with($s, 'api/');
        $expected = $n;
    } elseif ($mode === 'span') {
        for ($i = 0; $i < $n; ++$i) $sum += strspn($s, '0123456789', 4, 6);
        $expected = 6 * $n;
    } else {
        for ($i = 0; $i < $n; ++$i) $sum += comparePart($s, 'APH', 0, 3, true);
        $expected = $n;
    }
    $elapsed = hrtime(true) - $t;
    if ($sum !== $expected) throw new LogicException("Unexpected sum $sum");
    return $elapsed / $n;
}
$mode = $argv[1] ?? 'prefix';
// Warm the loop's containing function as well as its inner calls.
for ($i = 0; $i < 40; ++$i) measureBuiltins($mode, 'api/123456', 100);
echo measureBuiltins($mode, 'api/123456', 250000), "\n";
