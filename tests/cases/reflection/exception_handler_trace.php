<?php
// set_exception_handler runs from a fresh top-level frame: the trace of an
// exception created inside it has no caller file/line ([internal function])
set_exception_handler(function ($e) {
    $inner = new Exception();
    echo $inner->getTraceAsString(), "\n";
});
throw new Exception("x");
