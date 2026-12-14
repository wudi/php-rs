<?php
function checked_exists_int(array $items, $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_string(array $items, string $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_literal(array $items): bool {
    return array_key_exists("value\0key", $items);
}
function checked_exists_bool(array $items, bool $key): bool {
    return array_key_exists($key, $items);
}
function checked_exists_loop(array $items, int $rounds): int {
    hrtime(true);
    $hits = 0;
    for ($i = 0; $i < $rounds; ++$i) {
        if (array_key_exists($i & 3, $items)) {
            ++$hits;
        }
    }
    return $hits;
}

$packed = [7, null, 9];
unset($packed[2]);
$value = null;
$mixed = [-3 => null, 1 => 7, '01' => false, "value\0key" => &$value, '' => 9];
$int = 'checked_exists_int';
$string = 'checked_exists_string';
$literal = 'checked_exists_literal';
$bool = 'checked_exists_bool';
for ($i = 0; $i < 32; ++$i) {
    $int($packed, 1);
    $string($mixed, '01');
    $literal($mixed);
    $bool($packed, true);
}
var_dump($int($packed, 1), $int($packed, 2), $int($packed, -1));
var_dump($int($mixed, -3), $int($mixed, 1), $int($mixed, 0));
var_dump($bool($packed, true), $bool([], false));
var_dump($string($mixed, '1'), $string($mixed, '01'), $string($mixed, '-3'));
var_dump($string($packed, '1'), $string($packed, '01'));
var_dump($literal($mixed), $literal(['other' => 1]));
unset($mixed["value\0key"]);
var_dump($literal($mixed), $value, checked_exists_loop($packed, 128));

set_error_handler(function ($level, $message) {
    echo $level, ':', $message, "\n";
    return true;
});
var_dump($int($mixed, null), $int($mixed, 1.5));
restore_error_handler();
