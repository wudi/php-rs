<?php
function read_field($row, $key) {
    return [$row[$key], $row['field'] ?? 'missing', isset($row[$key]), array_key_exists($key, $row)];
}

function read_list($row) {
    ['field' => $field, 'other' => $other] = $row;
    return [$field, $other];
}

function read_temporaries($row, $key) {
    return [array_reverse($row)[$key], $row[strtolower($key)], array_reverse($row)[strtolower($key)]];
}

$key = strtolower('FIELD');
$first = ['before' => 1, 'field' => 2, 'other' => 3];
$second = ['other' => 4, 'wrong' => 5, 'field' => 6];
for ($i = 0; $i < 200; ++$i) {
    read_field($first, $key);
    read_list($first);
    read_temporaries($first, $key);
}
foreach ([$first, $second, array_reverse($first), ['field' => null]] as $row) {
    var_dump(read_field($row, $key), read_temporaries($row, $key));
}
var_dump(read_list($second));

// Separate a copy, leave an interior hole, then reinsert the same bytes.
$copy = $first;
unset($copy[$key]);
set_error_handler(static function ($severity, $message) { echo $message, "\n"; });
var_dump(read_field($copy, $key));
// Lookup uses all bytes. Only the diagnostic stops at the first NUL.
var_dump(read_field(["a" => 1, "a\0b" => 2], "a\0c"));
$copy[$key] = 'new';
var_dump(read_field($copy, $key), read_field($first, $key));
restore_error_handler();

$number = 7;
$copy[$key] =& $number;
$before = read_field($copy, $key);
$number = 42;
var_dump($before, read_field($copy, $key));
$keys = ['1', '01', '-1', '-0', '', "x\0y", 'field'];
$row = array_flip($keys);
foreach ($keys as $name) {
    var_dump(read_field($row, $name));
}
$key[0] = 'y';
var_dump(read_field(['yield' => 9, 'field' => 10], $key));
