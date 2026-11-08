<?php
// The collector's own bookkeeping must not trip a second memory_limit fatal
// while a shutdown function runs after the main script's delayed OOM.
register_shutdown_function(function () {
    $a = new stdClass();
    $a->self = $a;
    unset($a);
    gc_collect_cycles();
    echo "only one fatal\n";
});
$a = str_repeat('a', 3 * 1024 * 1024);
$b = $a . $a;
echo "done\n";
