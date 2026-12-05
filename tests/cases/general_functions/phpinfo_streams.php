<?php
ob_start();
$result = phpinfo();
$info = ob_get_clean();

$transports = function_exists('stream_get_transports') ? stream_get_transports() : [];
var_dump(
    $result,
    str_contains($info, "\nRegistered PHP Streams => " . implode(', ', stream_get_wrappers()) . "\n"),
    str_contains($info, "\nRegistered Stream Socket Transports => " . ($transports ? implode(', ', $transports) : 'none registered') . "\n"),
    str_contains($info, "\nRegistered Stream Filters => " . implode(', ', stream_get_filters()) . "\n"),
);
