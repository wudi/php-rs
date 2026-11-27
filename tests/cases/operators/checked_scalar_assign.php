<?php

function checked_scalar_assign($integer, $float) {
    $value = $integer;
    $value += 7;
    var_dump($value);
    $value = $integer;
    $value -= 7;
    var_dump($value);
    $value = $integer;
    $value *= 7;
    var_dump($value);
    $value = $integer;
    $value &= 7;
    var_dump($value);
    $value |= 16;
    $value ^= 3;
    var_dump($value);

    $value = $float;
    $value += 3;
    $value -= 1.25;
    $value *= 2;
    $value /= 4;
    var_dump($value);
    $alias =& $value;
    $value += 0.5;
    var_dump($alias);
    $result = $value += 1;
    var_dump($value, $result);
}

foreach ([0, -17, PHP_INT_MIN, PHP_INT_MAX] as $integer) {
    checked_scalar_assign($integer, 1.5);
}
checked_scalar_assign(7, INF);
checked_scalar_assign(7, NAN);

try {
    $value = 1.5;
    $value /= 0;
} catch (DivisionByZeroError $error) {
    echo get_class($error), '|', $error->getMessage(), "\n";
}
