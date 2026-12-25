<?php
function scan_column($rows, $key) {
    $sum = 0;
    try {
        for ($i = 0; $i < 80; ++$i) {
            $row = $rows[$i];
            $sum += 1;
            $sum += $row[$key];
            $sum += $row[$key];
        }
    } catch (Throwable $e) {
        echo $e::class, ': ', $e->getMessage(), "\n";
    }
    var_dump($sum, $i, $row);
    if (is_array($row)) {
        $row['price'] = -1;
        var_dump($rows[min($i, 79)]['price'] ?? 'absent');
    }
}

$rows = array_fill(0, 80, ['price' => 1, 'id' => -2, 1 => 4, '01' => 5]);
$rows[79] = ['id' => 7, 'price' => 2, '01' => 3, 1 => -1];
foreach (['price', 'id', 1, '1', '01'] as $key) scan_column($rows, $key);
unset($rows[79]['price']);
$rows[79]['price'] = 11;
scan_column($rows, 'price');

set_error_handler(static function ($level, $message) {
    throw new ErrorException($message);
});
$ref = 6;
foreach ([['price' => &$ref], ['price' => '7'], ['price' => 2.5],
          ['price' => PHP_INT_MAX], ['price' => []], ['price' => null],
          ['id' => 1], [], null] as $last) {
    $rows[79] = $last;
    scan_column($rows, 'price');
}
var_dump($ref);
unset($rows[79]);
scan_column($rows, 'price');
restore_error_handler();

// A written key and two distinct literals must not reuse the first lookup.
$rows = array_fill(0, 80, ['p' => 1, 'q' => 3]);
$sum = 0;
$key = 'p';
for ($i = 0; $i < 80; ++$i) {
    $row = $rows[$i];
    $sum += $row[$key];
    $key = 'q';
    $sum += $row[$key];
}
var_dump($sum);
$sum = 0;
for ($i = 0; $i < 80; ++$i) {
    $row = $rows[$i];
    $sum += $row['p'];
    $sum += $row['q'];
}
var_dump($sum);
