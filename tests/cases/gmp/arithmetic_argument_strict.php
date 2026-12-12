<?php
// requires: gmp
declare(strict_types=1);

foreach ([2, 2.0, '2', true] as $exponent) {
    try {
        var_dump((string) gmp_powm(3, $exponent, 13));
    } catch (TypeError $error) {
        echo $error->getMessage(), PHP_EOL;
    }
}
var_dump((string) (new ReflectionFunction('gmp_powm'))->getParameters()[1]->getType());
