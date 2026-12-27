<?php
function readByte(string $text, int $index) {
    return [$text[$index], $text[$index] ?? 'missing'];
}

$bytes = "A\0\xff0";
for ($i = 0; $i < 200; ++$i) {
    $index = ($i % 8) - 4;
    $pair = readByte($bytes, $index);
    if ($i >= 192) {
        echo $index, ' ', bin2hex($pair[0]), ' ', bin2hex($pair[1]), "\n";
    }
}

set_error_handler(function ($severity, $message) {
    echo $message, "\n";
});
foreach ([-5, 4, PHP_INT_MIN, PHP_INT_MAX] as $index) {
    var_dump(readByte($bytes, $index));
}
var_dump(readByte('', 0));
restore_error_handler();
