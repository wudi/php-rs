<?php
// memory_limit = -1 disables the check entirely
ini_set('memory_limit', '-1');
$a = str_repeat("y", 20 * 1024 * 1024);
echo strlen($a), "\n";
echo ini_get('memory_limit'), "\n";
// and it can be put back afterwards
var_dump(ini_set('memory_limit', '8M'));
var_dump(ini_get('memory_limit'));
