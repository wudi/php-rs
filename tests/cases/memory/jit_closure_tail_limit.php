<?php
// A callback entered through a plain CV tail must run only once on OOM.
ini_set('memory_limit', '8M');
ini_set('fatal_error_backtraces', '0');
function expandRows($sizes, $byte) {
    return array_map(static function ($size) use ($byte) {
        if ($size > 100) echo "expanding $byte\n";
        return str_repeat($byte, $size);
    }, $sizes);
}
for ($i = 0; $i < 180; ++$i) expandRows([4, 8], 'a');
expandRows([1, 16 * 1024 * 1024, 2], 'b');
echo "unreachable\n";
