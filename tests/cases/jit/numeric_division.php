<?php
// `int / int` is an int when the quotient is exact and a float otherwise, so
// the native body carries the quotient's kind at run time. The loop must stay
// native (only intrinsics, arithmetic and echo): its sum is echoed after it.
$n = 100000;
$sum = 0;
for ($i = 0; $i < $n; $i++) {
    $sum += intdiv($i, 3);
}
echo $sum, "\n";

// a slot that keeps the quotient: exact and inexact values, copies included
$q = 7 / 2;
echo $q, "\n";
$copy = $q;
echo $copy, "\n";
$q = 6 / 2;
echo $q, "\n";
echo -7 / 2, "\n";
echo 10 / 4, "\n";
echo 0 / 5, "\n";
// a quotient that does not fit an int is the double PHP returns
echo PHP_INT_MIN / -1, "\n";
// `$x /= n` stores the quotient back into the slot
$x = 9;
$x /= 3;
echo $x, "\n";
// a quotient's text, and a loop that prints one every iteration
echo "res=" . (10 / 4), "\n";
for ($i = 1; $i <= 5; $i++) {
    echo $i, " / ", 4, " = ", $i / 4, "\n";
}
