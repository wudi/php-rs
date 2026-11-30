<?php
// requires: phar

if (($argv[1] ?? '') === 'build') {
    $archive = new Phar($argv[2]);
    $archive['pages/index.php'] = '<?php include "heading.php"; echo $_SERVER["SCRIPT_NAME"];';
    $archive['pages/heading.php'] = '<?php echo "heading|";';
    $archive['root.php'] = '<?php include "root-heading.php";';
    $archive['root-heading.php'] = '<?php echo "root heading";';
    $archive->setStub('<?php
$_SERVER["SCRIPT_NAME"] ?? null;
Phar::mungServer(["SCRIPT_NAME"]);
Phar::webPhar("web-fixture", "pages/index.php", rewrite: function ($path) {
    if (PHP_SAPI === "cli") {
        echo "rewrite callback";
    }
    return $path;
});
echo basename(Phar::running(false) ?: $_SERVER["SCRIPT_NAME"]), "|";
echo file_exists("phar://web-fixture/pages/index.php") ? "registered\n" : "missing\n";
__HALT_COMPILER();');
    exit;
}

$variable = 'SCRIPT_NAME';
foreach ([[], [123], [&$variable], ['unknown'], array_fill(0, 5, 'SCRIPT_NAME')] as $variables) {
    try {
        var_dump(Phar::mungServer($variables));
    } catch (PharException $error) {
        echo $error->getMessage(), "\n";
    }
}
try {
    Phar::webPhar();
} catch (PharException $error) {
    echo $error->getMessage(), "\n";
}
$directory = sys_get_temp_dir() . '/phar-web-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/app.phar.php";
try {
    $output = [1 => STDOUT, 2 => STDERR];
    $process = proc_open([PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'build', $path], $output, $pipes);
    var_dump(proc_close($process));
    $process = proc_open([PHP_BINARY, '-n', $path], $output, $pipes);
    var_dump(proc_close($process));

    $listener = stream_socket_server('tcp://127.0.0.1:0', $errno, $error);
    $address = stream_socket_get_name($listener, false);
    fclose($listener);
    $log = "$directory/server.log";
    $server = proc_open([PHP_BINARY, '-n', '-S', $address, '-t', $directory],
        [1 => ['file', $log, 'a'], 2 => ['file', $log, 'a']], $pipes);
    try {
        foreach (['/app.phar.php', '/app.phar.php/pages/index.php', '/app.phar.php/root.php'] as $uri) {
            for ($attempt = 0; $attempt < 80; $attempt++) {
                $socket = @stream_socket_client("tcp://$address", $errno, $error, 0.1);
                if ($socket !== false) {
                    break;
                }
                usleep(25000);
            }
            if ($socket === false) {
                throw new RuntimeException('Unable to connect to the local PHP server');
            }
            stream_set_timeout($socket, 5);
            fwrite($socket, "GET $uri HTTP/1.0\r\nHost: localhost\r\n\r\n");
            [$headers, $body] = explode("\r\n\r\n", stream_get_contents($socket), 2);
            fclose($socket);
            foreach (explode("\r\n", $headers) as $header) {
                if (preg_match('/^(HTTP\/|Location:)/i', $header)) {
                    echo $header, "\n";
                }
            }
            echo $body, "\n";
        }
    } finally {
        proc_terminate($server);
        proc_close($server);
        unlink($log);
    }
} finally {
    if (is_file($path)) {
        unlink($path);
    }
    rmdir($directory);
}
