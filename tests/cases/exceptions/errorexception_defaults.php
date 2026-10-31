<?php
// Zend: when `$filename` is given but `$line` is null, the line is reset to 0.
$e = new ErrorException("m", 0, E_ERROR, "abc.php");
var_dump($e->getFile(), $e->getLine(), $e->getSeverity());
$e = new ErrorException("m", 0, E_ERROR, "abc.php", 123);
var_dump($e->getFile(), $e->getLine());
$e = new ErrorException("m", 0, E_WARNING);
var_dump($e->getFile() === __FILE__, $e->getLine(), $e->getSeverity());
