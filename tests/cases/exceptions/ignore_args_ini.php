<?php
// default_exception_new honors the setting for omitting trace arguments.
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
