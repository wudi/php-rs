<?php
// Hot-path timings for Decimal and Rational arithmetic.

function bench(string $label, callable $fn): void
{
    $start = hrtime(true);
    $fn();
    $ms = (hrtime(true) - $start) / 1e6;
    printf("%s %.3f ms\n", $label, $ms);
}

bench("decimal add 100k", function () {
    $a = Decimal\Decimal::valueOf("1.23456789");
    $b = Decimal\Decimal::valueOf("9.87654321");
    $s = Decimal\Decimal::valueOf(0);
    for ($i = 0; $i < 100000; $i++) {
        $s = $a->add($b);
    }
    echo $s, "\n";
});

bench("decimal mul 100k", function () {
    $a = Decimal\Decimal::valueOf("1.23456789");
    $s = Decimal\Decimal::valueOf(1);
    for ($i = 0; $i < 100000; $i++) {
        $s = $s->mul($a);
    }
});

bench("decimal div 50k", function () {
    $a = Decimal\Decimal::valueOf(1);
    $b = Decimal\Decimal::valueOf(3);
    for ($i = 0; $i < 50000; $i++) {
        $a->div($b);
    }
});

bench("rational add 50k", function () {
    $a = Decimal\Rational::valueOf("1.5");
    $b = Decimal\Rational::valueOf("0.25");
    for ($i = 0; $i < 50000; $i++) {
        $a = $a->add($b);
    }
    echo $a, "\n";
});

bench("decimal ln 1k", function () {
    $a = Decimal\Decimal::valueOf("12345.6789");
    for ($i = 0; $i < 1000; $i++) {
        $a->ln();
    }
});

bench("decimal pow 1k", function () {
    $a = Decimal\Decimal::valueOf("1.2345");
    for ($i = 0; $i < 1000; $i++) {
        $a->pow("2.7");
    }
});
