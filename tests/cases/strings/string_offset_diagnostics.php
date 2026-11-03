<?php
// zend_check_string_offset / zend_wrong_string_offset_error.
$s = 'abc';
var_dump(isset($s['  1']), $s['  1'] ?? 'miss');
var_dump(isset($s['1a']), $s['1a'] ?? 'miss');
try {
    var_dump($s[[1]] ?? 'miss');
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    var_dump(isset($s[new stdClass]));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
try {
    $s[1.9] += 1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
