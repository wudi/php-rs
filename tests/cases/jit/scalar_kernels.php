<?php
declare(strict_types=1);

// 1. Hot top-level loop (OSR)
$sum = 0;
for ($i = 0; $i < 10000; $i++) {
    $sum += ($i * 3) ^ ($i >> 1);
}
echo "loop=$sum\n";

// 2. Typed iterative function (leaf JIT)
function sum_squares(int $n): int {
    $acc = 0;
    for ($i = 1; $i <= $n; $i++) {
        $acc += $i * $i;
    }
    return $acc;
}
echo "sq=", sum_squares(1000), "\n";

// 3. Typed recursive function (native self-recursion)
function fib(int $n): int {
    if ($n <= 1) {
        return $n;
    }
    return fib($n - 1) + fib($n - 2);
}
echo "fib=", fib(22), "\n";

// 4. Untyped recursive function
function ufib($n) {
    if ($n <= 1) {
        return $n;
    }
    return ufib($n - 1) + ufib($n - 2);
}
echo "ufib=", ufib(20), "\n";

// 5. Float nested loop (Mandelbrot checksum)
function mandel(int $size): int {
    $sum = 0;
    for ($y = 0; $y < $size; $y++) {
        $ci = 2.0 * $y / $size - 1.0;
        for ($x = 0; $x < $size; $x++) {
            $cr = 2.0 * $x / $size - 1.5;
            $zr = 0.0;
            $zi = 0.0;
            $iter = 0;
            while ($iter < 50 && ($zr * $zr + $zi * $zi) <= 4.0) {
                $tr = $zr * $zr - $zi * $zi + $cr;
                $zi = 2.0 * $zr * $zi + $ci;
                $zr = $tr;
                $iter++;
            }
            $sum += $iter;
        }
    }
    return $sum;
}
echo "mandel=", mandel(60), "\n";

// 6. Bitwise, shifts, modulo, spaceship, pre/post inc/dec
function mix_ops(int $n): int {
    $a = 7;
    for ($i = 1; $i <= $n; $i++) {
        $b = ($a << 2) ^ ($a >> 1);
        $c = ($b & 0xFFFF) | ($i % 13);
        $cmp = ($c <=> $a);
        $a = $c + $cmp;
        ++$a;
        --$a;
    }
    return $a;
}
echo "mix=", mix_ops(500), "\n";

// 7. Int -> float return widening
function widen_ret(int $n): float {
    $s = 0;
    for ($i = 0; $i < $n; $i++) {
        $s += $i;
    }
    return $s;
}
var_dump(widen_ret(100));
