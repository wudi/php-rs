<?php
ini_set('memory_limit', '64M');
function grow_copies(string $left, string $right): void {
    $joined = $left . $right;
    $map = [$joined => [$joined]];
    $copy = $map;
    $copy[$joined][] = $left;
    $copy[$right] = $right . $left;
    $edited = $joined;
    $edited[0] = 'X';
    $edited .= $right;
    echo strlen($joined), ' ', bin2hex(substr($edited, -4)), ' ',
         count($map[$joined]), ' ', count($copy[$joined]), ' ',
         (int) ($map[$joined][0] === $joined), "\n";
}

foreach ([1, 32, 16356, 16357, 16358, 20000] as $size) {
    grow_copies(str_repeat("é\0", intdiv($size, 3)) . str_repeat('a', $size % 3), "\xff\0π");
}

// Check live and released memory without depending on exact allocator sizes.
$base = memory_get_usage();
$rows = [];
for ($i = 0; $i < 2048; ++$i) {
    $value = "x\0" . $i;
    $row = [$value];
    $rows[] = $row;
    $row[7] = $value;
    $row['key'] = $value;
    $rows[] = $row;
}
$live = memory_get_usage();
var_dump($live > $base, memory_get_peak_usage() >= $live, @ini_set('memory_limit', '1M'));
unset($rows, $row);
var_dump(memory_get_usage() < $live, ini_get('memory_limit'));
