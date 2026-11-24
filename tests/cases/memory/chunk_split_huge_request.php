<?php
// chunk_split's whole result is requested in one zend_string_safe_falloc:
// 100M + 100M of payload plus the zend_string header, page-aligned. The
// rounding follows REAL_PAGE_SIZE (4 KiB on Linux, 16 KiB on Apple silicon).
ini_set('memory_limit', '128M');
$s = str_repeat('a', 100 * 1024 * 1024);
echo "built\n";
var_dump(chunk_split($s, 1024 * 1024 * 1024, $s));
