<?php
declare(strict_types=1);

// 1. Float division by zero inside JIT must throw DivisionByZeroError
function div_loop(int $n, float $start): float {
    $s = 0.0;
    for ($i = $n; $i >= 0; $i--) {
        $s += $start / $i;
    }
    return $s;
}
try {
    div_loop(100, 10.0);
} catch (DivisionByZeroError $e) {
    echo "div0=", $e->getMessage(), "\n";
}

// 2. Modulo by zero & PHP_INT_MIN % -1 === 0
function mod_check(int $a, int $b): int {
    $acc = 0;
    for ($i = 0; $i < 100; $i++) {
        $acc = $a % $b;
    }
    return $acc;
}
var_dump(mod_check(PHP_INT_MIN, -1));
try {
    mod_check(10, 0);
} catch (DivisionByZeroError $e) {
    echo "mod0=", $e->getMessage(), "\n";
}

// 3. Negative shift & >=64 shift
function shift_check(int $x, int $s): int {
    $r = 0;
    for ($i = 0; $i < 100; $i++) {
        $r = $x << $s;
    }
    return $r;
}
var_dump(shift_check(1, 64));
var_dump(shift_check(1, 3));
try {
    shift_check(1, -1);
} catch (ArithmeticError $e) {
    echo "negshift=", $e->getMessage(), "\n";
}

// 4. NaN comparisons and PHP 8.5 NaN-to-bool warning inside JIT
function nan_ops(float $x): int {
    $c = 0;
    for ($i = 0; $i < 50; $i++) {
        if ($x <= 4.0) { $c += 1; }
        if ($x === $x) { $c += 2; }
        if ($x !== $x) { $c += 4; }
        $c += ($x <=> 1.0);
    }
    return $c;
}
echo "nan_ops=", nan_ops(NAN), "\n";

function nan_to_bool(float $x): bool {
    $r = false;
    for ($i = 0; $i < 5; $i++) {
        $r = (bool)$x;
    }
    return $r;
}
var_dump(nan_to_bool(1.5));
var_dump(nan_to_bool(NAN));
