<?php
// bcfloor/bcceil/bcround (ext/bcmath)
foreach (["1.0000", "1.45", "-1.45", "-2.000", "0.000", "-0.0001", "2.1"] as $v) {
    echo $v, " floor=", bcfloor($v), " ceil=", bcceil($v), "\n";
}
$modes = [
    RoundingMode::HalfAwayFromZero, RoundingMode::HalfTowardsZero,
    RoundingMode::HalfEven, RoundingMode::HalfOdd,
    RoundingMode::TowardsZero, RoundingMode::AwayFromZero,
    RoundingMode::NegativeInfinity, RoundingMode::PositiveInfinity,
];
foreach (["0.5", "1.5", "2.5", "-0.5", "-1.5", "1.2345"] as $v) {
    foreach ($modes as $m) {
        echo bcround($v, 1, $m), " ";
    }
    echo "<- $v\n";
}
echo bcround("1.005", 2), "\n";
echo bcround("1.5"), "\n";
