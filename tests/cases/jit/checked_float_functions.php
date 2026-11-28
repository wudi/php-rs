<?php
function checked_float_arithmetic($a, $b) {
    if ($a < $b) {
        $result = ($a + $b) * $b;
    } else {
        $result = $a - $b;
    }
    return $result / $b;
}

function checked_float_product($a, $b) {
    return $a * $b;
}

function checked_float_order($a, $b) {
    return $a <= $b;
}

foreach (['checked_float_arithmetic', 'checked_float_product', 'checked_float_order'] as $warm) {
    for ($i = 0; $i < 24; $i++) {
        $warm(1.0, 2.0);
    }
}

var_dump(checked_float_arithmetic(1.0, 2.0), checked_float_arithmetic(4.0, 2.0));
var_dump(checked_float_product(-0.0, 2.0), checked_float_product(INF, 0.0));
var_dump(checked_float_order(NAN, 1.0), checked_float_order(-0.0, 0.0));
try {
    checked_float_arithmetic(4.0, -0.0);
} catch (DivisionByZeroError $error) {
    echo $error->getMessage(), "\n";
}
