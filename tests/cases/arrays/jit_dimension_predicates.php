<?php
function field_empty($row, $key) {
    return empty($row[$key]);
}

function field_present($row, $key) {
    return isset($row[$key]) && array_key_exists($key, $row);
}

function temporary_predicates($row, $key) {
    return [
        empty(array_reverse($row)[strtolower($key)]),
        isset(array_reverse($row)[strtolower($key)]),
        array_key_exists(strtolower($key), array_reverse($row)),
    ];
}

for ($i = 0; $i < 300; ++$i) {
    field_empty(['key' => 1], 'key');
    field_present(['key' => 1], 'key');
    temporary_predicates(['key' => 1], 'KEY');
}

set_error_handler(static function ($severity, $message) {
    echo $severity, ' ', $message, "\n";
});
$value = NAN;
foreach ([[], ['key' => null], ['key' => 0], ['key' => '0'], ['key' => []],
          ['key' => new stdClass], ['key' => NAN], ['key' => &$value]] as $row) {
    var_dump(field_empty($row, 'key'), field_present($row, 'key'), temporary_predicates($row, 'KEY'));
}
restore_error_handler();

set_error_handler(static function ($severity, $message) {
    throw new ErrorException($message);
});
try {
    var_dump(field_empty(['key' => &$value], 'key'));
} catch (ErrorException $e) {
    echo 'caught ', $e->getMessage(), "\n";
}
restore_error_handler();
