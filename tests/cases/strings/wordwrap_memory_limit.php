<?php
// PHP_FUNCTION(wordwrap) sizes the whole result up front with
// zend_string_safe_falloc before the loop runs, so a 65534-byte text with a
// 65535-byte break accumulates a request past 4 GiB and the limit trips then.
$str = str_repeat('x', 65534);
$str2 = str_repeat('x', 65535);
wordwrap($str, 1, $str2);
echo "unreachable\n";
