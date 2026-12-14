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

// Preserve array parameters and preceding writes when a later operation fails.
function owned_array_sum(array $values) {
    $sum = 0;
    $count = count($values);
    for ($i = 0; $i < $count; $i++) {
        $sum += $values[$i];
    }
    return $sum;
}

function owned_array_write(array $values, int $count): int {
    for ($i = 0; $i < $count; $i++) {
        $values[$i] += 1;
    }
    return $values[$count - 1];
}

$source = array_fill(0, 80, 1);
$source[64] = PHP_INT_MAX;
var_dump(owned_array_sum($source));
var_dump(owned_array_write($source, 80), $source[0], $source[64]);

function owned_foreach_sum(array $values) {
    $sum = 0;
    foreach ($values as $key => $value) {
        $sum += $key + $value;
    }
    return $sum;
}
$mixed = array_fill(0, 80, 1);
$mixed[64] = 2.5;
var_dump(owned_foreach_sum($mixed));

// These shapes must retain interpreter snapshot/COW semantics.
function owned_foreach_snapshot(array $values): int {
    $sum = 0;
    foreach ($values as $value) {
        $values[2] = 99;
        $sum += $value;
    }
    return $sum;
}
function owned_array_alias(array $values): int {
    $copy = $values;
    $copy[0] = 99;
    return $values[0];
}
var_dump(owned_foreach_snapshot([1, 2, 3, 4]));
for ($warm = 0; $warm < 20; $warm++) {
    $result = owned_array_alias([1, 2, 3]);
}
var_dump($result);
