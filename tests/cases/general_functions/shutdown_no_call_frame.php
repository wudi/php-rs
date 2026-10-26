<?php
// a shutdown function registered from the top level has no previous call
// frame: locations report [no active file]:0 and func_* see a dynamic call
register_shutdown_function(function () {
    try {
        func_get_args();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
    try {
        forward_static_call('strlen', 'x');
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
});
echo "done\n";
