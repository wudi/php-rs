<?php
// A key expression and a property fetch can both produce temporaries.
class KeyTable {
    public array $data = [1 => null, '01' => false, '' => 42, 'x' => 0];
}
class KeyOwner {
    public function __destruct() { echo "released\n"; }
}
function freshRow() {
    return ['x' => new KeyOwner()];
}
function keyOf($value) {
    echo "key\n";
    return $value;
}
function &keyReference(&$key) { return $key; }
$table = new KeyTable;
foreach (['1', '01', '', 'missing', true, false, -1] as $key) {
    $hit = array_key_exists($saved = (string) $key, $table->data);
    var_dump($saved, $hit, array_key_exists(keyOf($key), $table->data));
}
$key = 'x';
var_dump(array_key_exists(keyReference($key), $table->data), $key);
var_dump(array_key_exists(keyOf('x'), freshRow()));
echo "after lookup\n";
try {
    array_key_exists(keyOf([]), freshRow());
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
set_error_handler(function ($level, $text) use ($table) {
    echo $level, ' ', $text, "\n";
    $table->data = ['other' => 1];
    var_dump(array_key_exists((string) 'other', $table->data));
    return true;
});
try {
    var_dump(array_key_exists(keyOf(null), $table->data));
    var_dump(array_key_exists(keyOf('other'), $table->data));
    var_dump(array_key_exists(keyOf(1.25), $table->data));
} finally {
    restore_error_handler();
}
