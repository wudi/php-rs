<?php
function checked_int_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_float_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_bool_lookup(array $values, int $index) {
    return $values[$index];
}

function checked_assoc_count(array $values): int {
    return count($values) + sizeof($values);
}

function checked_packed_sum(array $values, int $length): int {
    hrtime(true);
    $sum = 0;
    for ($i = 0; $i < $length; ++$i) {
        $sum += $values[$i];
    }
    return $sum;
}

$integers = [11, 22, 33];
$floats = [2.0, -0.0, 3.0];
$booleans = [false, true, false];
$assoc = ['one' => 1, 'two' => [2], 'three' => 3];
$readInt = 'checked_int_lookup';
$readFloat = 'checked_float_lookup';
$readBool = 'checked_bool_lookup';
$size = 'checked_assoc_count';
for ($i = 0; $i < 24; $i++) {
    $readInt($integers, 1);
    $readFloat($floats, 1);
    $readBool($booleans, 1);
    $size($assoc);
}
var_dump(checked_int_lookup($integers, 1));
var_dump(checked_float_lookup($floats, 1), checked_bool_lookup($booleans, 1));
var_dump(checked_assoc_count($assoc));

$linked = 44;
$references = [11, &$linked, 33];
var_dump(checked_int_lookup($references, 1));
$linked = 55;
var_dump(checked_int_lookup($references, 1), checked_int_lookup([11, 2.25, 33], 1));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_int_lookup($integers, -1));
restore_error_handler();
var_dump(checked_packed_sum(range(1, 100), 100), $integers[1], $references[1]);
