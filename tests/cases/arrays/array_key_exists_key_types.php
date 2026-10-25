<?php
// array_key_exists dispatches on the key type itself: a resource warns and
// uses its id, everything else goes through the normal offset conversion
// (array.c:7059).
$a = [1, 2];
foreach ([[1], new stdClass, null, 1.5, true, false, '1', 1] as $k) {
    try {
        var_dump(array_key_exists($k, $a));
    } catch (Throwable $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
$f = fopen('php://memory', 'r');
var_dump(array_key_exists($f, []));
