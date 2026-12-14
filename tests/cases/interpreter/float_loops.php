<?php
function float_blend(float $left, int $offset, float $right): float {
    $left -= (float) $offset;
    if ($left <= $right) {
        return ($left + $right) * $right;
    }
    return $left / $right;
}

function float_product(float $left, float $right): float {
    return $left * $right;
}

function float_order(float $left, float $right): int {
    return $left <=> $right;
}

$blend = 'float_blend';
$product = 'float_product';
$order = 'float_order';
for ($i = 0; $i < 320; ++$i) {
    $blend(4.0, 2, 3.0);
    $product(2.0, 3.0);
    $order(2.0, 3.0);
}

var_dump($blend(4.0, 2, 3.0), $blend(8.0, 2, 3.0));
var_dump($blend(0.0, PHP_INT_MIN, 2.0));
var_dump($product(-0.0, 2.0), is_nan($product(INF, 0.0)));
$nan = unpack('E', hex2bin('fff800000000002a'))[1];
echo bin2hex(pack('E', $product($nan, 2.0))), "\n";
var_dump($order($nan, 1.0), $order(1.0, $nan), $order(-0.0, 0.0));
foreach ([0.0, -0.0] as $zero) {
    try {
        $blend(8.0, 2, $zero);
    } catch (DivisionByZeroError $error) {
        echo $error->getMessage(), "\n";
    }
}

$sum = 0.0;
try {
    for ($i = 0; $i < 150; ++$i) {
        $sum += 0.5;
        $quotient = $sum / (129 - $i);
    }
} catch (DivisionByZeroError $error) {
    var_dump($i, $sum, $quotient);
    echo $error->getMessage(), "\n";
}
