<?php
// lowering the limit below the live heap warns and fails, leaving the old
// value in place; the request continues
ini_set('memory_limit', '64M');
$a = str_repeat("x", 2 * 1024 * 1024);
var_dump(ini_set('memory_limit', '1M'));
var_dump(ini_get('memory_limit'));
echo strlen($a), "\n";
