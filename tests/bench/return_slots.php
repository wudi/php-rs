<?php
// Keep the number of locals fixed while varying the physical temporary tail.
$mode = $argv[1] ?? 'early';
$width = max(1, (int)($argv[2] ?? 128));
$n = max(1, (int)($argv[3] ?? 200000));
$work = str_repeat('$sum += $a[0];', $width);
eval('function readSlots($a, $stop) {
    if ($stop) return func_num_args();
    $sum = 0; ' . $work . '
    return $sum;
}');
$mask = match ($mode) {
    'early' => -1,
    'mixed' => 63,
    'late' => 0,
};
function runSlots($n, $mask) {
    $a = [1];
    $total = 0;
    for ($i = 0; $i < $n; ++$i) {
        $total += readSlots($a, ($i & $mask) !== $mask);
    }
    return $total;
}
require __DIR__ . '/framework_pass.php';
do {
    $start = hrtime(true);
    $total = runSlots($n, $mask);
    $ms = (hrtime(true) - $start) / 1e6;
} while (finishFrameworkPass($ms, $total));
