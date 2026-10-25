<?php
// php_stream_temp_create_ex encloses a memory stream that registers a
// resource id of its own (memory.c:567), so php://temp and data:// consume
// two ids while php://memory consumes one (bug44818, gh19705).
foreach ([['php://memory', 'r'], ['php://temp', 'r'], ['data://text/plain,hi', 'r']] as [$url, $mode]) {
    $f = fopen($url, $mode);
    echo $url, ' ', (int) $f, "\n";
}
$f = fopen('data://text/plain,hi', 'r');
echo 'filter ', (int) stream_filter_append($f, 'string.toupper', STREAM_FILTER_READ), "\n";
echo 'memory ', (int) fopen('php://memory', 'w'), "\n";
