<?php
// GH-14643: an OOM raised between shutdown callbacks must be reported.
// Allocation sizes and source locations depend on the allocator; compare the
// number of fatal reports and exit status, not those incidental numbers.
if (($argv[1] ?? '') !== 'child') {
    exec(escapeshellarg(PHP_BINARY) . ' -n -d memory_limit=128M -d fatal_error_backtraces=0 '
        . escapeshellarg(__FILE__) . ' child 2>&1', $output, $status);
    var_dump(preg_match_all('/Fatal error: Allowed memory size/', implode("\n", $output)));
    var_dump($status);
    exit;
}
class Logger {
    public function __construct() {
        register_shutdown_function(function () {
            $this->flush();
            register_shutdown_function([$this, 'flush'], true);
        });
    }
    public function flush($final = false) {}
}
while (true) { $a = new Logger(); }
