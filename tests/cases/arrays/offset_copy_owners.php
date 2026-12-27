<?php
// Read the same offsets before and after a mixed table separates.
function readOffsets(array $table, array $keys): array {
    $values = [];
    foreach ($keys as $key) {
        if (isset($table[$key])) {
            $values[] = $table[$key];
        }
    }
    return $values;
}

$keys = [
    '0', '-0', '01', '-1', '+1', '1', "1\0", "k\0x", "k\0x\0",
    '9223372036854775807', '9223372036854775808',
    '-9223372036854775808', '-9223372036854775809',
];
$table = [];
foreach ($keys as $i => $key) {
    $table[$key] = $i;
}
unset($table['01'], $table['+1']);
$copy = $table;
foreach ($table as $key => $value) {
    unset($table[$key]);
    $table[$key] = $value + 1;
    break;
}
var_dump(array_keys($table), readOffsets($copy, $keys));
$text = str_repeat("a\0", 4);
$table["k\0x"] = $text;
$table["k\0x\0"] =& $text;
for ($i = 0; $i < 100; ++$i) {
    $snapshot = readOffsets($table, $keys);
}
$text[0] = 'b';
var_dump($snapshot, readOffsets($table, $keys));
