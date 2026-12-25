<?php
// The same read site must handle scalar arithmetic and a general conversion.
function accumulate($rows, $key, $total) {
    for ($i = 0; $i < 32; ++$i) {
        $row = $rows[$i & 1];
        $total += $row[$key];
        $total -= $row['fee'];
        $total *= $row['rate'];
    }
    return $total;
}
$amount = 3;
$rows = [
    ['amount' => &$amount, 'fee' => true, 'rate' => 1],
    ['amount' => 4, 'fee' => 0.25, 'rate' => 1.0],
];
var_dump(accumulate($rows, 'amount', 0), accumulate($rows, 'amount', PHP_INT_MAX));
$amount = '7';
var_dump(accumulate($rows, 'amount', 0));

// A reference target can alias the source, and a used compound assignment
// must still publish its result even when the operands are integers.
function update(&$sum, $row) {
    $sum += $row[0];
    return [$sum += $row[0], $sum];
}
$sum = 5;
var_dump(update($sum, [&$sum]), $sum);

function fallbacks($row) {
    $calls = 0;
    $out = [];
    for ($i = 0; $i < 8; ++$i) {
        $out[] = $row[$i & 7] ?? $row['fallback'] ?? ++$calls;
    }
    return [$out, $calls];
}
$row = [false, 0, '', null, [], &$amount];
var_dump(fallbacks($row));
$row['fallback'] = 'value';
var_dump(fallbacks($row));

// An ordinary miss can run PHP. Read the accumulator after the handler.
function missing($row) {
    $sum = 1;
    set_error_handler(static function ($severity, $message) use (&$sum) {
        echo $message, "\n";
        $sum = 40;
    });
    $sum += $row['missing'];
    restore_error_handler();
    return $sum;
}
var_dump(missing([]));

// Index evaluation precedes the update, even when the key is also the target.
function advance($values) {
    $i = 0;
    for ($n = 0; $n < 5; ++$n) $i += $values[$i];
    return $i;
}
var_dump(advance([1, 2, 0, -3]));

// The old row can own the last reference to a destructible value.
class PreviousRow {
    public function __destruct() { echo "released\n"; }
}
function replace_row($rows) {
    $row = new PreviousRow();
    for ($i = 0; $i < 2; ++$i) {
        $row = $rows[$i & 1];
        echo $row[0], "\n";
    }
}
replace_row([[1], [2]]);
