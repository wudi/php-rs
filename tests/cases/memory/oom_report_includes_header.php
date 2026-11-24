<?php
// A huge string allocation is reported page-aligned with the zend_string
// header included: 16 MiB of payload rounds up one page (4 KiB on Linux,
// 16 KiB on Apple silicon), never the bare power-of-two payload.
ini_set('memory_limit', '8M');
// the fatal's stack trace differs between reference builds; keep it off
ini_set('fatal_error_backtraces', '0');
$s = str_repeat('a', 1024 * 1024);
var_dump(str_split($s, 1));
