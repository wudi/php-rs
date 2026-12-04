--TEST--
EvIo synchronizes a Linux write-only log through the stream-backed stdio cast
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_OS_FAMILY !== 'Linux') die('skip needs the Linux stdio seek callback');
?>
--FILE--
<?php
$path = tempnam(sys_get_temp_dir(), 'ev-sync-log');
$file = fopen($path, 'wb');
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
fwrite($view, str_repeat('a', 8193));
stream_set_chunk_size($view, 13);
set_error_handler(static function (int $level, string $message) use ($watcher, $view): bool {
    printf("%d %s (logical=%d shared=%d)\n", $level, $message, ftell($view), ftell($watcher->fd));
    return true;
});
var_dump(fsync($view), ftell($view), fdatasync($view), fwrite($view, 'Z'));
restore_error_handler();
fclose($view);

$view = $watcher->fd;
stream_set_chunk_size($view, 13);
stream_set_read_buffer($view, 0);
set_error_handler(static function (int $level, string $message): bool {
    echo "$level $message\n";
    return true;
});
var_dump(fdatasync($view), ftell($view));
restore_error_handler();
fclose($view);
fclose($file);
var_dump(substr(file_get_contents($path), -2));
unlink($path);
?>
--EXPECT--
8 fsync(): Read of 13 bytes failed with errno=9 Bad file descriptor (logical=8192 shared=8192)
bool(true)
int(8193)
bool(true)
int(1)
8 fdatasync(): Read of 2 bytes failed with errno=9 Bad file descriptor
bool(true)
int(8194)
string(2) "aZ"
