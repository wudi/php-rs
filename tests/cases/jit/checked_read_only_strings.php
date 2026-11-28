<?php
function checked_has_bytes(string $value): bool {
    return str_contains($value, "\0\xff");
}

function checked_prefix(string $value): bool {
    return str_starts_with($value, "A\0");
}

function checked_suffix(string $value): bool {
    return str_ends_with($value, "\xffB");
}

function checked_length(string $value): int {
    return strlen($value);
}

function checked_first_byte(string $value): int {
    return ord($value);
}

function checked_binary_compare(string $left, string $right): int {
    return strcmp($left, $right);
}

foreach (['checked_has_bytes', 'checked_prefix', 'checked_suffix',
          'checked_length', 'checked_first_byte'] as $read) {
    for ($i = 0; $i < 24; ++$i) {
        $read("\xff");
    }
}
$compare = 'checked_binary_compare';
for ($i = 0; $i < 24; ++$i) {
    $compare("\0\xff", "\0\x01");
}

var_dump(checked_has_bytes("A\0\xffB"), checked_has_bytes("A\xffB"));
var_dump(checked_prefix("A\0\xffB"), checked_suffix("A\0\xffB"));
var_dump(checked_length("A\0\xffB"), checked_first_byte("\xff"));
var_dump(checked_binary_compare("\0\xff", "\0\x01"));
set_error_handler(function ($kind, $message) {
    echo $message, "\n";
    return true;
});
var_dump(checked_first_byte("AB"));
restore_error_handler();
