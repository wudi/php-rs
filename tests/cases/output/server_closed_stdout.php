<?php
// requires: ffi
// Only the isolated server closes fd 1. Its response uses the client socket.
if (PHP_OS_FAMILY === 'Windows') {
    return;
}
$root = sys_get_temp_dir() . '/server-output-' . bin2hex(random_bytes(8));
mkdir($root, 0700);
file_put_contents($root . '/index.php', <<<'PHP'
<?php
$libc = FFI::cdef('int close(int fd);');
register_shutdown_function(static function () { echo 'shutdown'; });
if ($libc->close(1) !== 0) {
    throw new Exception('close failed');
}
echo 'first,', 'second,';
PHP);
try {
    $server = proc_open(
        [PHP_BINARY, '-n', '-d', 'ffi.enable=1', '-S', '127.0.0.1:0', '-t', $root],
        [STDIN, STDOUT, ['pipe', 'w']], $pipes
    );
    if (!$server) {
        throw new Exception('could not launch server');
    }
    try {
        stream_set_timeout($pipes[2], 5);
        $line = fgets($pipes[2]);
        if (!$line || !preg_match('~http://127[.]0[.]0[.]1:(\d+)~', $line, $match)) {
            throw new Exception('server did not start');
        }
        $context = stream_context_create(['http' => ['timeout' => 5]]);
        echo file_get_contents("http://127.0.0.1:$match[1]/index.php", false, $context), "\n";
    } finally {
        proc_terminate($server);
        fclose($pipes[2]);
        proc_close($server);
    }
} finally {
    unlink($root . '/index.php');
    rmdir($root);
}
