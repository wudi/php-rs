<?php
function classify($x) {
    return match ($x) {
        1, 2 => "small",
        3 => "three",
        "a" => "letter",
        default => "other",
    };
}
echo classify(1), " ", classify(2), " ", classify(3), " ", classify("a"), " ", classify(9), "\n";
$m = match (true) { $x = false => "no", default => "yes" };
echo $m, "\n";
