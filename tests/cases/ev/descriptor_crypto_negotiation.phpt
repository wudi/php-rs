--TEST--
EvIo socket views retain plain I/O after an unsupported TLS upgrade
--EXTENSIONS--
ev
--FILE--
<?php
[$owner, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($owner, Ev::READ, static function (): void {});
$view = $watcher->fd;
$closed = fopen('php://memory', 'w+');
fclose($closed);

set_error_handler(static function (int $level, string $message): bool {
    printf("%d %s\n", $level, $message);
    return true;
});
foreach ([
    static fn() => stream_socket_enable_crypto($view, true),
    static fn() => stream_socket_enable_crypto($view, false, null, 123),
    static fn() => stream_socket_enable_crypto($view, false, null, $closed),
] as $upgrade) {
    try {
        $upgrade();
    } catch (TypeError | ValueError $failure) {
        echo $failure->getMessage(), "\n";
    }
}

var_dump(stream_socket_enable_crypto($view, false, null, $view));
var_dump(stream_socket_enable_crypto($view, true, STREAM_CRYPTO_METHOD_TLS_CLIENT));
stream_context_set_option($view, 'ssl', 'crypto_method', STREAM_CRYPTO_METHOD_TLS_CLIENT);
var_dump(stream_socket_enable_crypto($view, true, null, $peer));

ini_set('html_errors', '1');
ini_set('docref_root', '/manual/');
ini_set('docref_ext', '.html');
var_dump(stream_socket_enable_crypto($view, false));
restore_error_handler();

stream_set_blocking($view, false);
fwrite($peer, 'plain');
var_dump(fread($view, 5));
fclose($view);
fclose($owner);
fclose($peer);
?>
--EXPECT--
stream_socket_enable_crypto(): Argument #3 ($crypto_method) must be specified when enabling encryption
stream_socket_enable_crypto(): Argument #4 ($session_stream) must be of type resource or null, int given
stream_socket_enable_crypto(): Argument #4 ($session_stream) must be an open stream resource
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(true)
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(false)
2 stream_socket_enable_crypto(): This stream does not support SSL/crypto
bool(false)
2 stream_socket_enable_crypto() [<a href='/manual/streams.crypto.html'>streams.crypto.html</a>]: This stream does not support SSL/crypto
bool(true)
string(5) "plain"
