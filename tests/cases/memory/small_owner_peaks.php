<?php
function transientTables(int $count): void {
    $rows = [];
    for ($i = 0; $i < $count; ++$i) {
        $rows[] = [$i, "k" . $i => [$i + 1]];
    }
}

// Observe only after frame cleanup. A peak must survive both the frees
// and a subsequent change to the request's limit.
foreach (["64M", "32M", "64M"] as $limit) {
    memory_reset_peak_usage();
    $before = memory_get_usage();
    transientTables(1200);
    $after = memory_get_usage();
    ini_set("memory_limit", $limit);
    $peak = memory_get_peak_usage();
    echo ini_get("memory_limit"), "\n";
    var_dump($peak > $before, $peak > $after);
    memory_reset_peak_usage();
    var_dump(memory_get_peak_usage() < $peak);
}
