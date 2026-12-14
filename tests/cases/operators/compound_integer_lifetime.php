<?php
function keepInteger($n) { return $n; }
function updateInteger($n) {
    $x = $n;
    $x += $x;
    $y = $n;
    $y *= $y;
    $z = $n;
    $z -= keepInteger($z);
    $up = $down = $n;
    ++$up;
    --$down;
    var_dump($x, $y, $z, $up, $down);
}
foreach ([0, 1, -3, 3037000500, PHP_INT_MAX, PHP_INT_MIN, 1.5, '42'] as $value) {
    updateInteger($value);
}
$number = 11;
$alias =& $number;
$alias += $number;
$alias -= keepInteger(4);
$alias *= $alias;
var_dump($number, $alias);

function loopWithFinally($stop) {
    $sum = 0;
    try {
        for ($i = 0; $i < 5000; ++$i) {
            $sum += $i;
            if ($i === $stop) throw new Exception((string) $sum);
        }
    } finally {
        for ($i = 5; $i > 0; --$i) $sum -= $i;
        echo "finally $sum\n";
    }
    return $sum;
}
try {
    loopWithFinally(3200);
} catch (Exception $e) {
    echo "caught ", $e->getMessage(), "\n";
}
var_dump(loopWithFinally(-1));
