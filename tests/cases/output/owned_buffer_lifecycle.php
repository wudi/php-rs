<?php
// Snapshots survive cleanup; handler input and returned raw bytes stay separate.
foreach ([112, 112 + (1 << 32)] as $flags) {
    ob_start(null, 0, $flags);
    echo str_repeat("a\0", 8500);
    $status = ob_get_status();
    $snapshot = ob_get_contents();
    $returned = ob_get_clean();
    var_dump($status['flags'], $status['buffer_size'], $status['buffer_used']);
    var_dump(strlen($snapshot), $snapshot === $returned, md5($returned));
}
$events = [];
ob_start();
ob_start(function ($bytes, $phase) use (&$events) {
    $events[] = [strlen($bytes), $phase];
    return strtoupper($bytes);
}, 4096);
echo str_repeat('c', 3000);
echo str_repeat('d', 2000);
ob_clean();
echo 'tail';
$tail = ob_get_clean();
$outer = ob_get_clean();
var_dump($events, $tail, strlen($outer), md5($outer));
