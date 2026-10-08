<?php
echo "Hello, World!\n";
echo 1 + 2 * 3, "\n";
echo 10 / 4, "\n";
echo 7 % 3, "\n";
echo 2 ** 10, "\n";
$x = 5;
$y = $x * 2;
echo "x=$x y=$y\n";
$a = [1, 2, 3];
$a[] = 4;
echo count($a), "\n";
if ($x > 3) { echo "big\n"; } else { echo "small\n"; }
$n = 0;
while ($n < 3) { echo "n=$n\n"; $n = $n + 1; }
for ($i = 0; $i < 3; $i++) { echo "i=$i\n"; }
echo "a: ", $a[1], " ", $a[3], "\n";
$s = "abc" . "def";
echo $s, "\n";
