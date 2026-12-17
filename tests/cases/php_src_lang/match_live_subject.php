<?php
$x = 1;
echo match ($x) {
    ($x = 2) + 10 => 'A',
    1 => 'B',
    2 => 'C',
    default => 'D',
}, $x;
echo "\n";

// An evaluated subject is still read only once, before conditions run.
$x = 1;
echo match ($x + 0) {
    ($x = 2) + 10 => 'A',
    1 => 'B',
    2 => 'C',
    default => 'D',
}, $x;
echo "\n";
