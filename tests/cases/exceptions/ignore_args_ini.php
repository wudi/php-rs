<?php
// zend_default_exception_new honors zend.exception_ignore_args.
$f = function ($secret, $other) {
    throw new Exception();
};
try {
    $f("hunter2", "x");
} catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
ini_set("zend.exception_ignore_args", 1);
try {
    $f("hunter2", "x");
} catch (Exception $e) {
    echo $e->getTraceAsString(), "\n";
}
