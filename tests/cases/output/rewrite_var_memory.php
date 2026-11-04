<?php
// php_raw_url_encode allocates 3x the input before truncating, so a 20M
// string under a 64M limit reports the 60M request (gh15179)
ini_set('memory_limit', '64M');
$var = str_repeat('a', 20 * 1024 * 1024);
output_add_rewrite_var($var, $var);
