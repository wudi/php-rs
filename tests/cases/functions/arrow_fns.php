<?php
$base = 100;
$add = fn($x) => fn($y) => $x + $y + $base;
echo $add(1)(2), "\n";
$nums = [1, 2, 3];
$squared = array_map(fn($n) => $n * $n, $nums);
print_r($squared);
