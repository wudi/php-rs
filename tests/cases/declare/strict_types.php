<?php
declare(strict_types=1);
function f(int $x): int { return $x; }
try { f("5"); } catch (TypeError $e) { echo "strict caught\n"; }
echo f(5), "\n";
