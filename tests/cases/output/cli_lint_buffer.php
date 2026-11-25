<?php
// Lint's result and parse diagnostic belong to the request's output buffers;
// request shutdown flushes them even though the source is never executed.
// var_dump deliberately produces deprecated handler output: bypassing the
// buffer would leak the raw lint result instead of discarding it.
$path = tempnam(sys_get_temp_dir(), 'php-rs-lint-');
try {
    foreach (["<?php echo 'NEVER';", '<?php function ('] as $source) {
        file_put_contents($path, $source);
        $lines = [];
        exec(escapeshellarg(PHP_BINARY) . ' -n -d output_handler=var_dump -l '
            . escapeshellarg($path) . ' 2>&1', $lines, $status);
        foreach ($lines as $line) {
            echo str_replace($path, 'fixture.php', $line), "\n";
        }
        echo "status:", $status, "\n";
    }
} finally {
    unlink($path);
}
