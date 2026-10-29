<?php
// A failed include() raises its warning before the included frame exists, so
// debug_backtrace inside the error handler still sees the caller sitting on
// the include op: Zend repeats that frame as an `include()` pseudo frame.
function handler($no, $str, $file, $line) {
    foreach (debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS) as $i => $frame) {
        echo $i, ": ", $frame['function'] ?? '(none)', "\n";
    }
    return true;
}
set_error_handler('handler');
include 'no_such_file_for_backtrace.php';
