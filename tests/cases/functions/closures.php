<?php
$mk = function ($x) { return function ($y) use ($x) { return $x + $y; }; };
$add5 = $mk(5);
echo $add5(3), "\n";
$n = 1;
$f = function () use ($n) { return $n * 10; };
echo $f(), "\n";
$a = [3, 1, 2];
usort($a, function ($p, $q) { return $p <=> $q; });
echo implode(",", $a), "\n";
$map = function ($arr, $fn) { $out = []; foreach ($arr as $v) { $out[] = $fn($v); } return $out; };
print_r($map([1, 2, 3], function ($v) { return $v * 2; }));
