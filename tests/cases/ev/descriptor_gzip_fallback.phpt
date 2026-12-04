--TEST--
EvIo falls back to a readable socket when a wrapper offers a gzip stream for select
--EXTENSIONS--
ev
zlib
--FILE--
<?php
final class CompressedInput {
    public $context;
    public static $gzip;
    public static $fallback;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$gzip : self::$fallback;
    }
}

$path = tempnam(sys_get_temp_dir(), 'ev-gzip-');
$writer = gzopen($path, 'wb');
gzwrite($writer, 'compressed upload');
gzclose($writer);
$gzip = gzopen($path, 'rb');
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
CompressedInput::$gzip = $gzip;
CompressedInput::$fallback = $socket;
stream_wrapper_register('evcompressed', CompressedInput::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});

$wrapper = fopen('evcompressed://upload', 'r');
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher): void {
    $view = $watcher->fd;
    echo 'fallback read ', fread($view, 4), "\n";
    fclose($view);
    $watcher->stop();
});
$view = $watcher->fd;
$size = fstat($view)['size'];
fclose($view);
var_dump($size);
if ($size === 0) {
    fwrite($peer, 'ping');
    $watcher->start();
    Ev::run(Ev::RUN_NOWAIT);
    $watcher->stop();
}

$read = [$gzip];
$write = $except = null;
try {
    stream_select($read, $write, $except, 0);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n";
}
echo 'gzip read ', gzread($gzip, 17), "\n";
restore_error_handler();
gzclose($gzip);
unlink($path);
?>
--EXPECT--
cast=3
EvIo::createStopped(): Cannot represent a stream of type ZLIB as a select()able descriptor
cast=0
cast=0
int(0)
fallback read ping
stream_select(): Cannot represent a stream of type ZLIB as a select()able descriptor
No stream arrays were passed
gzip read compressed upload
