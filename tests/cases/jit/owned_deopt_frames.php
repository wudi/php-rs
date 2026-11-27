<?php
declare(strict_types=1);

function owned_steps(int $start, int $count) {
    $value = $start;
    for ($i = 0; $i < $count; $i++) {
        $value += 1;
    }
    return $value;
}

var_dump(owned_steps(7, 5));
var_dump(owned_steps(PHP_INT_MAX - 2, 5));
var_dump((new ReflectionFunction('owned_steps'))->invoke(PHP_INT_MAX - 1, 4));

function owned_mod(int $value, int $divisor): int {
    $sum = 0;
    for ($i = 0; $i < 5; $i++) {
        $sum += $value % $divisor;
    }
    return $sum;
}

var_dump(owned_mod(13, 5));
try {
    owned_mod(13, 0);
} catch (DivisionByZeroError $error) {
    $frame = $error->getTrace()[0];
    echo $error->getMessage(), '|', $frame['function'], '|',
        implode(',', $frame['args']), "\n";
}

function owned_recursive(int $depth, int $value) {
    if ($depth <= 0) {
        return $value;
    }
    return owned_recursive($depth - 1, $value + $value);
}

for ($warm = 0; $warm < 20; $warm++) {
    $result = owned_recursive(3, 1);
}
var_dump($result);
try {
    owned_recursive(65, 1);
} catch (TypeError $error) {
    $frame = $error->getTrace()[0];
    echo get_class($error), '|', $frame['function'], '|',
        gettype($frame['args'][1]), "\n";
}
