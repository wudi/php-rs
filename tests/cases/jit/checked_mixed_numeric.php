<?php
function mixed_trajectory(int $steps, float $rate, float $limit): float {
    $position = 0.0;
    for ($i = 0; $i < $steps; ++$i) {
        if ($i < $limit) {
            $position += $rate * $i;
        } else {
            $position -= (float) $i;
        }
    }
    return $position;
}

function mixed_division(float $value, int $scale): float {
    return ($scale + $value) / $scale;
}

$divide = 'mixed_division';
for ($i = 0; $i < 24; ++$i) {
    $divide(8.0, 2);
}
var_dump(mixed_trajectory(6, 1.25, 3.5));
var_dump(mixed_trajectory(3, -0.5, NAN));
var_dump(mixed_division(4.0, PHP_INT_MAX));
try {
    mixed_division(1.0, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
