<?php
// raising the limit takes effect immediately: this allocation fits under 64M
// but not under the 8M set first
ini_set('memory_limit', '8M');
ini_set('memory_limit', '64M');
$a = str_repeat("x", 20 * 1024 * 1024);
echo strlen($a), "\n";
var_dump(ini_get('memory_limit'));
