<?php
// A committed map with a transformed tail must not replay its callback on OOM.
ini_set('memory_limit', '8M');
ini_set('fatal_error_backtraces', '0');
function allocateRows($rows, $byte, $label) {
    return array_map(static function ($n) use ($label, $byte) {
        if ($n > 100) echo "$label $byte\n";
        return str_repeat($byte, $n);
    }, array_values($rows));
}
for ($i = 0; $i < 180; ++$i) allocateRows(['small' => 3], 'a', 'warm');
allocateRows(['first' => 1, 'large' => 16 * 1024 * 1024], 'b', 'allocating');
echo "unreachable\n";
