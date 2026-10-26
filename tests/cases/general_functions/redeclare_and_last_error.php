<?php
// zend_class_redeclaration_error's message, and the trace error_get_last()
// reports for a fatal error (EG(last_fatal_error_backtrace))
register_shutdown_function(function () {
    $e = error_get_last();
    var_dump(array_keys($e));
    var_dump($e['trace'][1]['function']);
});
function boom()
{
    eval("class Foo {}; class Foo {}");
}
boom();
