--TEST--
EvIo accepts a wrapper's file-backed temporary stream and falls back for a memory-backed one
--EXTENSIONS--
ev
--FILE--
<?php
final class UploadStorage {
    public $context;
    public static $select;
    public static $file;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$select : self::$file;
    }
}

function readUpload($select, $file): void {
    UploadStorage::$select = $select;
    UploadStorage::$file = $file;
    $wrapper = fopen('evupload://source', 'r');
    $watcher = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
    $view = $watcher->fd;
    printf("file=%d read=%s\n", (fstat($view)['mode'] & 0170000) === 0100000, fread($view, 7));
    fclose($view);
    fclose($wrapper);
}

stream_wrapper_register('evupload', UploadStorage::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$spilled = fopen('php://temp/maxmemory:1', 'w+');
fwrite($spilled, 'payload');
rewind($spilled);
fwrite($peer, 'backup!');
readUpload($spilled, $socket);

rewind($spilled);
readUpload(false, $spilled);

$memory = fopen('php://temp', 'w+');
fwrite($memory, 'payload');
rewind($memory);
fwrite($peer, 'backup!');
readUpload($memory, $socket);
restore_error_handler();
?>
--EXPECT--
cast=3
cast=3
file=1 read=payload
cast=3
cast=0
cast=0
file=1 read=payload
cast=3
EvIo::createStopped(): Cannot represent a stream of type TEMP as a select()able descriptor
cast=0
cast=0
file=0 read=backup!
