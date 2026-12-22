<?php
// The default content type is retained once, when the first output sends headers.
$before = memory_get_usage();
echo "first\n";
$sent = memory_get_usage();
echo "second\n";
$again = memory_get_usage();
var_dump($sent > $before, $again === $sent, headers_sent(), headers_list());
