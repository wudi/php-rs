<?php
// CLI enumeration uses the same module identities, including no-stub modules,
// and prints PHP/Zend sections in the reference's case-insensitive sort order.
passthru(escapeshellarg(PHP_BINARY) . ' -n -m', $status);
var_dump($status);
