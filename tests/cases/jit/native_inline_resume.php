<?php
function inline_product(int $x) {
    return $x * $x;
}

function inline_offset(int $x) {
    return inline_product($x) + 7;
}

function inline_branch(int $x) {
    if ($x < 0) {
        return $x - 5;
    }
    return $x + 3;
}

$sum = 0;
for ($i = 0; $i < 500; ++$i) {
    $sum += inline_branch($i - 200);
}
var_dump($sum, $i);

// The first overflowing multiplication happens after OSR. Replay the
// outer call with its original argument and keep the prior increment.
$visits = 0;
for ($i = 3037000450; $i <= 3037000500; ++$i) {
    ++$visits;
    $result = inline_offset($i + 0);
}
var_dump($visits, $i, $result);

// Fail during argument preparation, before the callee has been entered.
$visits = 0;
try {
    for ($i = 0; $i < 80; ++$i) {
        ++$visits;
        $result = inline_branch(100 % (64 - $i));
    }
} catch (DivisionByZeroError $e) {
    var_dump($visits, $i, $result, $e->getMessage());
}
