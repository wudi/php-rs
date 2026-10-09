<?php
function f(int $x, string $s, float $y) { return $s . "|" . $x . "|" . ($y + 0.5); }
echo f("5", 7, "2"), "\n";
try { f("abc", 1, 1); } catch (TypeError $e) { echo "TypeError\n"; }
echo f(3, "a", 1), "\n";
