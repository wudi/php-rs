#[test]
fn cli_info_server() {
    super::Case::new("output/cli_info_server.php", r#"<?php
// `php -i` prints $_SERVER before the CLI rewrites php_self, script_filename,
// or request argc (sapi/cli/php_cli.c). The four script names stay empty and
// argv is not registered yet.
$cmd = escapeshellarg(PHP_BINARY) . ' -n -i';
$out = shell_exec($cmd);
$keys = ["PHP_SELF", "SCRIPT_NAME", "SCRIPT_FILENAME", "PATH_TRANSLATED", "argc", "argv"];
foreach (preg_split("/\r\n|\n|\r/", (string) $out) as $line) {
    foreach ($keys as $key) {
        if (str_starts_with($line, '$_SERVER[\'' . $key . '\']')) {
            echo $line, "\n";
        }
    }
}
"#)
        .with_script()
        .check(b"$_SERVER['PHP_SELF'] => \n$_SERVER['SCRIPT_NAME'] => \n$_SERVER['SCRIPT_FILENAME'] => \n$_SERVER['PATH_TRANSLATED'] => \n", 0);
}

#[test]
fn cli_lint_buffer() {
    super::Case::new("output/cli_lint_buffer.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"
Deprecated: PHP Request Shutdown: Producing output from user output handler var_dump is deprecated in Unknown on line 0
status:0

Deprecated: PHP Request Shutdown: Producing output from user output handler var_dump is deprecated in Unknown on line 0
status:255
"#.as_bytes(), 0);
}

#[test]
fn ob_memory_limit() {
    super::Case::new(
        "output/ob_memory_limit.php",
        r#"<?php
// php_output_handler_append grows the buffer by INITBUF_SIZE steps, and a
// large run is extended into the free pages after it, so memory_limit trips
// on the step that would move the buffer into a third chunk (bug45392).
// The fatal's "tried to allocate N" is a property of the reference build's
// startup heap, so it is suppressed: a bounce in the counter changes the
// whole block layout and the figure with it.
echo __LINE__ . "\n";
ini_set('memory_limit', "2M");
ini_set('display_errors', "0");
ob_start();
$i = 0;
while($i++ < 5000)  {
  echo str_repeat("may not be displayed ", 42);
}
ob_end_clean();
echo "the buffer did not hit the limit\n";
"#,
    )
    .check(b"8\n", 255);
}

#[test]
fn rewrite_var_memory() {
    super::Case::new("output/rewrite_var_memory.php", r#"<?php
// php_raw_url_encode allocates 3x the input before truncating, so a 20M
// string under a 64M limit reports the 60M request (gh15179)
ini_set('memory_limit', '64M');
$var = str_repeat('a', 20 * 1024 * 1024);
output_add_rewrite_var($var, $var);
"#)
        .check(r#"
Fatal error: Allowed memory size of 67108864 bytes exhausted (tried to allocate 62930944 bytes) in Standard input code on line 6
Stack trace:
#0 Standard input code(6): output_add_rewrite_var('aaaaaaaaaaaaaaa...', 'aaaaaaaaaaaaaaa...')
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn server_closed_stdout() {
    super::Case::new(
        "output/server_closed_stdout.php",
        r#"<?php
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
"#,
    )
    .with_script()
    .check(b"first,second,shutdown\n", 0);
}
