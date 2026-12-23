<?php
function report_guard($n) {
    echo "seen $n\n";
    if ($n === -2) throw new Exception('two');
}
function checked_value($n) {
    if ($n < 0) {
        report_guard($n);
        return $n + 100;
    }
    return (($n * 3) + 1) & 255;
}
for ($i = 0; $i < 200; ++$i) $v = checked_value($i);
var_dump($v);
foreach ([-1, 0, -2, 5, '4', 2.5, PHP_INT_MAX, -3] as $input) {
    try {
        var_dump(checked_value($input));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    }
}
