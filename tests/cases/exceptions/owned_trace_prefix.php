<?php
// Both trace APIs truncate the same live-frame prefix, including sensitive args.
function snapshot_trace_leaf(#[SensitiveParameter] $secret, $limit) {
    $trace = debug_backtrace(0, $limit);
    echo $limit, ':', implode(',', array_column($trace, 'function')), ':', get_class($trace[0]['args'][0]), "\n";
    ob_start();
    debug_print_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, $limit);
    $text = ob_get_clean();
    echo 'printed:', substr_count($text, "\n"), "\n";
}
function snapshot_trace_middle($limit) { snapshot_trace_leaf('secret', $limit); }
function snapshot_trace_outer($limit) { snapshot_trace_middle($limit); }
foreach ([0,1,2,3,9] as $limit) snapshot_trace_outer($limit);
