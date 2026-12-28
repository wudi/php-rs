<?php
function slabRoundTrip(int $count): void {
    $base = memory_get_usage();
    $rows = [];
    for ($i = 0; $i < $count; ++$i) {
        $rows[] = [$i, $i + 1, $i + 2, $i + 3];
    }
    $live = memory_get_usage();
    $alias = $rows;
    unset($rows);
    $held = memory_get_usage();
    unset($alias);
    $end = memory_get_usage();
    var_dump($live > $base, $held === $live, $end === $base);
}
foreach ([1, 8, 32, 96, 96, 8] as $count) slabRoundTrip($count);
