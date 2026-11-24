<?php
// php_str_to_str_ex counts the matches first and then requests the whole
// result in one zend_string_safe_falloc, so the OOM reports that request —
// not an intermediate buffer.
ini_set('memory_limit', '8M');
// the fatal's stack trace differs between reference builds; keep it off
ini_set('fatal_error_backtraces', '0');
var_dump(str_replace('a', str_repeat('b', 16), str_repeat('a', 1024 * 1024)));
