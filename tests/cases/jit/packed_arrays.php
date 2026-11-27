<?php
declare(strict_types=1);

// 1. Packed int array sum + count()
function arr_sum(array $a): int {
    $s = 0;
    $n = count($a);
    for ($i = 0; $i < $n; $i++) {
        $s += $a[$i];
    }
    return $s;
}
$nums = range(1, 5000);
echo "sum=", arr_sum($nums), "\n";

// 2. Packed float dot product
function dot(array $a, array $b): float {
    $s = 0.0;
    $n = count($a);
    for ($i = 0; $i < $n; $i++) {
        $s += $a[$i] * $b[$i];
    }
    return $s;
}
$fa = [];
$fb = [];
for ($i = 0; $i < 2000; $i++) {
    $fa[] = $i * 0.5;
    $fb[] = ($i % 7) * 0.25;
}
echo "dot=", round(dot($fa, $fb), 4), "\n";

// 3. Sieve of Eratosthenes (packed array read + AssignDim in-place write)
function sieve(int $n): int {
    $a = array_fill(0, $n, 1);
    for ($i = 2; $i * $i < $n; $i++) {
        if ($a[$i]) {
            for ($j = $i * $i; $j < $n; $j += $i) {
                $a[$j] = 0;
            }
        }
    }
    $c = 0;
    for ($i = 2; $i < $n; $i++) {
        $c += $a[$i];
    }
    return $c;
}
echo "primes=", sieve(10000), "\n";

// 4. COW preservation: aliasing an array before a hot JIT write loop
$orig = array_fill(0, 500, 10);
$copy = $orig;
for ($i = 0; $i < 500; $i++) {
    $orig[$i] += $i;
}
echo "cow_orig=", $orig[100], " cow_copy=", $copy[100], "\n";

// 5. Heterogeneous array deopt (element #200 is float -> promotes cleanly)
$mixed = array_fill(0, 300, 1);
$mixed[200] = 2.5;
$ms = 0;
for ($i = 0; $i < 300; $i++) {
    $ms += $mixed[$i];
}
var_dump($ms);

// 6. Out-of-bounds read deopt (emits exact PHP 8.5 warning)
$small = array_fill(0, 100, 1);
$os = 0;
for ($i = 0; $i <= 100; $i++) {
    $os += $small[$i];
}
echo "oob_sum=$os\n";
