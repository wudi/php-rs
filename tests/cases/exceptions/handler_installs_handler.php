<?php
// zend_user_exception_handler: the running handler is unset for the call, so
// one the handler installs itself survives (GH-13446) and an exception the
// handler throws goes to it (GH-10695).
set_exception_handler(function (\Throwable $exception) {
    echo 'Caught: ' . $exception->getMessage() . "\n";
    set_exception_handler(function (\Throwable $exception) {
        echo 'Caught: ' . $exception->getMessage() . "\n";
    });
    throw new \Exception('exception handler');
});

throw new \Exception('main');
