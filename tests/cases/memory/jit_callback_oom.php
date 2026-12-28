<?php
// A failed allocation in a hot callback must not replay the pending call.
ini_set('memory_limit', '8M');
ini_set('fatal_error_backtraces', '0');
function mapSizes($items) {
    return array_map(static function ($n) {
        if ($n > 100) echo "allocating\n";
        return str_repeat('x', $n);
    }, array_values($items));
}
for ($i = 0; $i < 160; ++$i) mapSizes(['small' => 10]);
mapSizes(['large' => 16 * 1024 * 1024]);
echo "unreachable\n";
