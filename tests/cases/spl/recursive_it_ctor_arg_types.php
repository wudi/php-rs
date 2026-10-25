<?php
// RecursiveIteratorIterator / RecursiveTreeIterator take any object (ZPP "o")
// and RecursiveTreeIterator hands it to RecursiveCachingIterator, which wants
// a RecursiveIterator; the reported errors name those internal classes.
foreach (['RecursiveIteratorIterator', 'RecursiveTreeIterator', 'RecursiveCachingIterator'] as $c) {
    foreach ([new ArrayIterator([]), 5, null, new stdClass] as $arg) {
        try {
            new $c($arg);
            echo "$c ok\n";
        } catch (Throwable $e) {
            echo get_class($e), ": ", $e->getMessage(), "\n";
        }
    }
}
