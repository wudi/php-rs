<?php
// iters: 200000
// Tracks the execution-local string owner cost on small native functions.
function inspect_length(string $s): int { return strlen($s); }
$text = str_repeat('abc', 16);
for ($i = 0; $i < 100; $i++) { inspect_length($text); }
$n = 200000;
$sum = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) { $sum += inspect_length($text); }
echo (hrtime(true) - $t) / $n, "\n";
