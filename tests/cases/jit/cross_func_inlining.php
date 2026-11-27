<?php
declare(strict_types=1);

// 1. Multi-branch scalar helper inlined inside a hot function loop
function clamp(int $x, int $lo, int $hi): int {
    if ($x < $lo) {
        return $lo;
    }
    if ($x > $hi) {
        return $hi;
    }
    return $x;
}

function sq(int $x): int {
    return $x * $x;
}

function run_helpers(int $n): int {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        $c = clamp($i % 200, 10, 150);
        $s += sq($c);
    }
    return $s;
}
echo "helpers=", run_helpers(5000), "\n";

// 2. Float helper inlined inside a top-level OSR loop
function lerp(float $a, float $b, float $t): float {
    return $a + ($b - $a) * $t;
}
$acc = 0.0;
for ($i = 0; $i < 2000; $i++) {
    $acc += lerp(1.0, 5.0, ($i % 100) * 0.01);
}
echo "lerp=", round($acc, 4), "\n";

// 3. Untyped helper function inlined + overflow deopt preserves exact stack trace & promotion!
function add_one($x) {
    return $x + 1;
}
$v = PHP_INT_MAX - 50;
for ($i = 0; $i < 100; $i++) {
    $v = add_one($v);
}
var_dump($v);

// 4. Division by zero inside an inlined helper must report the helper's exact frame in the exception!
function safe_div(float $a, float $b): float {
    return $a / $b;
}
try {
    $s = 0.0;
    for ($i = 100; $i >= 0; $i--) {
        $s += safe_div(10.0, (float)$i);
    }
} catch (DivisionByZeroError $e) {
    echo "div_err=", $e->getMessage(), " fn=", $e->getTrace()[0]['function'], "\n";
}
