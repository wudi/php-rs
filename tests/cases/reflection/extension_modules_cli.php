<?php
// CLI enumeration lists the registered PHP and Zend modules in the reference's
// case-insensitive sort order.
passthru(escapeshellarg(PHP_BINARY) . ' -n -m', $status);
var_dump($status);
