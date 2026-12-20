<?php
class BitAndAddArrayAccess implements ArrayAccess {
    public function offsetExists($offset): bool { return $offset === 2; }
    public function offsetGet($offset): mixed { return $offset + 40; }
    public function offsetSet($offset, $value): void {}
    public function offsetUnset($offset): void {}
}

$values = [10, 20, 30, 40];
$index = 2;
$sum = 0;
for ($i = 0; $i < 3; $i++) {
    $sum = $sum + $values[$index & 3];
}

$missing = [7];
$missing_index = 3;
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$missing_sum = 0;
$missing_sum = $missing_sum + $missing[$missing_index & 3];
restore_error_handler();

$alias =& $values;
$alias_sum = 0;
$alias_sum = $alias_sum + $alias[$index & 3];
$object_sum = 0;
$object_sum = $object_sum + (new BitAndAddArrayAccess)[$index & 3];

var_export([$sum, $missing_sum, $alias_sum, $object_sum]);
