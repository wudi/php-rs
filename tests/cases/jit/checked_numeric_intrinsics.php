<?php
function checked_root_sum(int $count): float {
    $sum = 0.0;
    for ($i = 0; $i < $count; ++$i) {
        $root = sqrt($i);
        if (is_finite($root)) {
            $sum += $root;
        }
    }
    return $sum;
}

function checked_numeric_abs(int $value) {
    return abs($value);
}

function checked_numeric_intdiv(int $left, int $right): int {
    return intdiv($left, $right);
}

function checked_non_finite(float $value): bool {
    if (is_nan($value)) {
        return true;
    }
    return is_infinite($value);
}

$abs = 'checked_numeric_abs';
$divide = 'checked_numeric_intdiv';
$nonfinite = 'checked_non_finite';
for ($i = 0; $i < 24; ++$i) {
    $abs(-4);
    $divide(42, 2);
    $nonfinite(0.0);
}
var_dump(checked_root_sum(4));
var_dump(checked_numeric_abs(-4), checked_numeric_abs(PHP_INT_MIN));
var_dump(checked_non_finite(NAN), checked_non_finite(INF), checked_non_finite(3.0));
try {
    checked_numeric_intdiv(1, 0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
try {
    checked_numeric_intdiv(PHP_INT_MIN, -1);
} catch (ArithmeticError $error) {
    echo $error->getMessage(), "\n";
}
