<?php
// The first allocation in a warm worker must count even before a script
// lowers its limit. Compare the direction of change across heap layouts.
foreach (['128M', '32M', '128M'] as $limit) {
    ini_set('memory_limit', $limit);
    memory_reset_peak_usage();
    $before = memory_get_usage();
    $values = range(0, 30000);
    $live = memory_get_usage();
    $peak = memory_get_peak_usage();
    unset($values);
    $after = memory_get_usage();
    printf("%s %d %d %d\n", ini_get('memory_limit'), $live > $before, $peak >= $live, $after < $live);
}
