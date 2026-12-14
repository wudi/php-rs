<?php
function integerModes($row, $keys) {
    foreach ($keys as $key) {
        $copy = $row[$key];
        yield [$key, $copy, $row[$key] ?? 'missing', isset($row[$key]), empty($row[$key])];
    }
}
function referenceModes(&$row, &$key) {
    return [$key, $row[$key], $row[$key] ?? 'missing', isset($row[$key]), empty($row[$key])];
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
$cell = null;
$row = [null, false, 0, '0', 1.5, 'live', 6, &$cell];
unset($row[6]);
foreach (integerModes($row, [0, 1, 2, 3, 4, 5, 6, 7, 7, 7, -1, PHP_INT_MAX]) as $i => $read) {
    var_dump($read);
    if ($i === 7) $cell = false;
    if ($i === 8) $cell = 45;
}
$row[-1] = 'negative';
$row[PHP_INT_MIN] = 'low';
$row[PHP_INT_MAX] = 'high';
foreach (integerModes($row, [-1, PHP_INT_MIN, PHP_INT_MAX, 7, 8]) as $read) {
    $key = $read[0];
    var_dump($read, $read === referenceModes($row, $key));
}
restore_error_handler();
