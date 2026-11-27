<?php

// 1. Polymorphic calls to the same untyped function
function add_any($a, $b) {
    $r = $a + $b;
    return $r;
}
for ($i = 0; $i < 40; $i++) {
    $x = add_any($i, 1);
}
var_dump($x);
var_dump(add_any(1.5, 2.25));
var_dump(add_any("10", "25"));

// 2. Variable aliased by reference inside a loop (must NOT break reference!)
$a = 0;
$ref = &$a;
for ($i = 0; $i < 200; $i++) {
    $a += 2;
}
echo "ref=$ref a=$a\n";

// 3. Reassignment to non-scalar after a hot scalar loop
$s = 0;
for ($i = 0; $i < 200; $i++) {
    $s += $i;
}
$s = "done:$s";
echo "$s\n";

// 4. Deep recursion (> 512 native frames) falls back cleanly to interpreter
function sum_down(int $n): int {
    if ($n <= 0) {
        return 0;
    }
    return $n + sum_down($n - 1);
}
for ($i = 0; $i < 20; $i++) {
    $small = sum_down(5);
}
echo "deep=", sum_down(700), "\n";
