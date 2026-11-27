<?php
// Differential test for Cranelift Tier-4 JIT native builtin intrinsics & TypeCheck folding.

function math_kernel_int(int $n): int {
    $acc = 0;
    for ($i = -$n; $i <= $n; $i++) {
        $a = abs($i);
        $lo = min($a, 50);
        $hi = max($lo, 5);
        $q = intdiv($hi + 17, 3);
        if (is_int($q) && !is_float($q) && is_scalar($q)) {
            $acc += $q;
        }
    }
    return $acc;
}

function math_kernel_float(int $n): float {
    $acc = 0.0;
    for ($i = 1; $i <= $n; $i++) {
        $x = (float)$i * 0.125;
        $s = sqrt($x) + abs(-$x) + floor($x) + ceil($x);
        $c = min(max($s, 1.5), 25.0);
        $t = sin($x) + cos($x) + fmod($c, 3.5);
        if (is_float($t) && is_finite($t) && !is_nan($t) && !is_infinite($t)) {
            $acc += $t;
        }
    }
    return $acc;
}

function exp_log_kernel(int $n): float {
    $sum = 0.0;
    for ($i = 1; $i <= $n; $i++) {
        $sum += log(exp((float)$i * 0.01));
    }
    return $sum;
}

function string_kernel(string $s, string $ch, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        if (is_string($s) && !is_array($s) && !is_null($s)) {
            $acc += strlen($s) + ord($ch) + strlen("lit") + ord("Z");
        }
    }
    return $acc;
}

function ord_deopt_check(string $s): int {
    return ord($s);
}

function array_sizeof_kernel(array $a, int $iters): int {
    $acc = 0;
    for ($i = 0; $i < $iters; $i++) {
        if (is_array($a) && !is_int($a)) {
            $acc += sizeof($a) + count($a);
        }
    }
    return $acc;
}

function safe_abs_call(int $x): int|float {
    return abs($x);
}

function safe_intdiv_call(int $a, int $b): int {
    return intdiv($a, $b);
}

function safe_min_f(float $a, float $b): float {
    return min($a, $b);
}

function rec_clamp(int $n): int {
    if ($n <= 1) {
        return 1;
    }
    return min(max(rec_clamp($n - 1) + abs($n - 5), 1), 100000);
}

// Warm up and verify whole-function & OSR loops
echo "int_kernel=" . math_kernel_int(200) . "\n";
echo "float_kernel=" . sprintf("%.9f", math_kernel_float(200)) . "\n";
echo "exp_log=" . sprintf("%.9f", exp_log_kernel(200)) . "\n";
echo "str_kernel=" . string_kernel("HelloWorld", "H", 200) . "\n";
echo "empty_str=" . string_kernel("", "A", 200) . "\n";
// Warm ord_deopt_check with 1-byte strings then verify PHP 8.5 deprecation deopt on len != 1
$ord_sum = 0;
for ($i = 0; $i < 25; $i++) {
    $ord_sum += ord_deopt_check("X");
}
echo "ord_sum=$ord_sum\n";
echo "ord_empty=" . ord_deopt_check("") . "\n";
echo "ord_multi=" . ord_deopt_check("AB") . "\n";
echo "arr_sizeof=" . array_sizeof_kernel([1, 2, 3, 4, 5], 200) . "\n";
echo "rec_clamp=" . rec_clamp(25) . "\n";

// Trigger function JIT compilation (threshold = 16) then exercise every deopt edge
$abs_sum = 0;
for ($i = 0; $i < 30; $i++) {
    $abs_sum += safe_abs_call(-$i);
}
echo "abs_sum=$abs_sum\n";
// Deopt: abs(PHP_INT_MIN) must promote to float
var_dump(safe_abs_call(PHP_INT_MIN));

$div_sum = 0;
for ($i = 1; $i <= 30; $i++) {
    $div_sum += safe_intdiv_call($i * 10, 3);
}
echo "div_sum=$div_sum\n";
// Deopt: DivisionByZeroError
try {
    safe_intdiv_call(10, 0);
} catch (DivisionByZeroError $e) {
    echo "div0=" . $e->getMessage() . "\n";
}
// Deopt: ArithmeticError on PHP_INT_MIN / -1
try {
    safe_intdiv_call(PHP_INT_MIN, -1);
} catch (ArithmeticError $e) {
    echo "min_neg1=" . $e->getMessage() . "\n";
}

// Warm safe_min_f then verify float values and IEEE-754 predicates
$mf = 0.0;
for ($i = 0; $i < 30; $i++) {
    $mf += safe_min_f((float)$i, 10.5);
}
echo "min_f_sum=" . sprintf("%.1f", $mf) . "\n";
var_dump(is_nan(NAN), is_nan(1.5), is_infinite(INF), is_finite(INF), is_finite(42));
