<?php
// iters: 1000
function bounded_snapshot_bench($depth) {
    if($depth>0) return bounded_snapshot_bench($depth-1);
    $trace=debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS,5);
    return count($trace);
}
$n=1000;
$t=hrtime(true);
for($i=0;$i<$n;++$i) bounded_snapshot_bench(12);
echo (hrtime(true)-$t)/$n,"\n";
