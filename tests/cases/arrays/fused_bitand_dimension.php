<?php
class BitAndArrayAccess implements ArrayAccess {
    public function offsetExists($offset): bool { return $offset === 2; }
    public function offsetGet($offset): mixed { return $offset + 40; }
    public function offsetSet($offset, $value): void {}
    public function offsetUnset($offset): void {}
}

$values = [10, 20, 30, 40];
$index = 2;
$hit = $values[$index & 3];

$missing = [7];
$missing_index = 3;
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$miss = $missing[$missing_index & 3];
restore_error_handler();

$alias =& $values;
$alias_hit = $alias[$index & 3];
$ref_index =& $index;
$ref_hit = $values[$ref_index & 3];
$object_hit = (new BitAndArrayAccess)[$index & 3];

var_export([$hit, $miss, $alias_hit, $ref_hit, $object_hit]);
