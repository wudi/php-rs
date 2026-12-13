<?php
// One million iterations per region. Print each checksum and elapsed nanoseconds.
function square(int $x): int {
    return $x * $x;
}

function choose(int $x): int {
    if ($x < 31) return $x + 7;
    return $x - 9;
}

function squarePlusTwo(int $x): int {
    return square($x) + 2;
}

$n = 1000000;
$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s += square($i & 255);
}
echo $s, " ", hrtime(true) - $t, "\n";

$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s += choose($i & 63);
}
echo $s, " ", hrtime(true) - $t, "\n";

$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s += squarePlusTwo($i & 255);
}
echo $s, " ", hrtime(true) - $t, "\n";

$s = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $s += ($i * 31) & 255;
}
echo $s, " ", hrtime(true) - $t, "\n";
