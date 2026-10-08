<?php
// fib iterative
function fib($n) {
    $a = 0; $b = 1;
    for ($i = 0; $i < $n; $i++) {
        $t = $a + $b; $a = $b; $b = $t;
    }
    return $a;
}
echo fib(30), "\n";

// fizzbuzz
for ($i = 1; $i <= 20; $i++) {
    if ($i % 15 == 0) echo "FizzBuzz";
    elseif ($i % 3 == 0) echo "Fizz";
    elseif ($i % 5 == 0) echo "Buzz";
    else echo $i;
    echo "\n";
}

// string building
$out = "";
$s = "hello";
$len = 0;
for ($i = 0; $i < 5; $i++) { $len++; }
echo "len=$len\n";

// associative array
$ages = ["alice" => 30, "bob" => 25];
$ages["carol"] = 35;
echo $ages["alice"] + $ages["carol"], "\n";

// ternary chains
$n = 7;
echo $n > 5 ? "big" : ($n > 3 ? "mid" : "small"), "\n";

// nested arrays + null coalescing would come later
$m = [[1, 2], [3, 4]];
echo $m[1][0], "\n";
