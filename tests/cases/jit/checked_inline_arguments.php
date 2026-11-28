<?php
function checked_add_arguments(int $first, int $second): int {
    return $first + $second;
}

function checked_prepare_arguments(int $base, int $factor): int {
    return checked_add_arguments($base, $factor * 2);
}

$call = 'checked_prepare_arguments';
for ($i = 0; $i < 24; ++$i) {
    $call(10, $i);
}
var_dump($call(10, 9));
try {
    $call(10, PHP_INT_MAX);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($call(10, 3));
