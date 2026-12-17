<?php
// A multi-byte search counts replacements only after reserving the result.
// A failed allocation leaves the count from earlier rules visible at shutdown.
ini_set('memory_limit', '16M');
register_shutdown_function(function () {
    global $count;
    var_dump($count);
});
$count = -1;
$subject = 'x' . str_repeat('a', 1024 * 1024);
str_replace(['x', 'aa'], ['y', str_repeat('b', 64)], $subject, $count);
