<?php
// All cases visit the same loop. The second read can leave native code
// after the first update has become visible.
function scan_rows($rows, $n, $key) {
    $sum = 0;
    try {
        for ($i = 0; $i < $n; ++$i) {
            $row = $rows[$i];
            $sum += $row[0];
            $sum += $row[$key];
        }
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
    var_dump($sum, $i, $row);
    $row[0] = 'local';
    var_dump($rows[min($i, $n - 1)][0] ?? 'absent');
}

$rows = array_fill(0, 64, [1, 2]);
$rows[63] = [3, 4];
scan_rows($rows, 64, 1);
set_error_handler(static function ($level, $message) {
    throw new ErrorException($message);
});
$ref = 8;
foreach ([[5, '7'], [5, &$ref], [1, 2.5], [PHP_INT_MAX, 1], [6], [8, []],
          ['extra' => 'mixed', 0 => 9, 1 => 10]] as $last) {
    $rows[63] = $last;
    scan_rows($rows, 64, 1);
}
$rows[63] = [1, 2];
unset($rows[63][1]);
scan_rows($rows, 64, 1);
unset($rows[63]);
scan_rows($rows, 64, 1);
restore_error_handler();

// A reference in the outer array is read by value. The destination must
// still own the final row when execution leaves the loop.
function masked_rows($rows, $n) {
    $sum = 0;
    for ($i = 0; $i < $n; ++$i) {
        $row = $rows[$i & 31];
        $sum += $row[0];
    }
    $row[0] += 1;
    return [$sum, $row[0], $rows[31][0]];
}
$rows = array_fill(0, 32, [4]);
var_dump(masked_rows($rows, 128));
$last = [9];
$rows[31] =& $last;
var_dump(masked_rows($rows, 128), $last);
