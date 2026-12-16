<?php
// A builtin returning an owned byte vector transfers its payload to the string.
$source = str_repeat('x', 1024 * 1024);
echo "ready\n";
$before = memory_get_usage();
$reversed = strrev($source);
$live = memory_get_usage();
unset($reversed);
$after = memory_get_usage();
var_dump($live - $before >= strlen($source), $after === $before);
