<?php
// fatal_error_backtraces=0 drops the "Stack trace" block from the fatal error
ini_set('fatal_error_backtraces', '0');
ini_set('memory_limit', '8M');
$a = str_repeat("x", 20 * 1024 * 1024);
