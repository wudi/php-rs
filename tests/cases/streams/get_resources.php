<?php
// get_resources() (zend_builtin_functions.c:1578): every live resource keyed
// by id, optionally filtered by type name; a closed resource is gone.
$a = fopen('php://memory', 'w+');
$ctx = stream_context_create([]);
$b = fopen('php://memory', 'w+');
$f = stream_filter_append($b, 'string.toupper');
$p = proc_open('true', [], $pipes);

foreach ([null, 'stream', 'stream-context', 'stream filter', 'process', 'persistent stream', 'Unknown'] as $t) {
    $res = $t === null ? get_resources() : get_resources($t);
    echo var_export($t, true), " => ", implode(',', array_keys($res)), "\n";
}
try {
    get_resources('nope');
} catch (Throwable $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
fclose($a);
echo "after fclose: ", implode(',', array_keys(get_resources('stream'))), "\n";
