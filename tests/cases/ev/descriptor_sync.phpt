--TEST--
EvIo descriptor synchronization reconciles file offsets and preserves borrowed sockets
--EXTENSIONS--
ev
--FILE--
<?php
$callback = static function (): void {};

$file = tmpfile();
fwrite($file, "record\n");
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, $callback);
$view = $watcher->fd;
var_dump(fread($view, 1), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fsync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(stream_set_write_buffer($view, 0), fread($view, 2), fwrite($view, 'X'), fdatasync($view));
fclose($view);
rewind($file);
var_dump(fgets($file));
fclose($file);

[$reader, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($reader, Ev::READ, $callback);
$view = $watcher->fd;
stream_set_blocking($view, false);
stream_set_blocking($peer, false);
fwrite($peer, 'queue');
var_dump(fread($view, 1));
set_error_handler(static function (int $level, string $message) use ($view): bool {
    printf("%s (unread=%d)\n", $message, stream_get_meta_data($view)['unread_bytes']);
    return true;
});
var_dump(fsync($view), fdatasync($view));
restore_error_handler();
var_dump(fread($view, 4), fwrite($view, 'X'), fread($peer, 1));
fclose($view);
var_dump(fwrite($reader, 'ok'), fread($peer, 2));
$view = $watcher->fd;
fdatasync($view);
fclose($reader);
var_dump(fread($peer, 1), feof($peer));
fclose($view);
fclose($peer);

$log = tmpfile();
$watcher = EvIo::createStopped($log, Ev::READ, $callback);
$view = $watcher->fd;
$filter = stream_filter_append($view, 'string.toupper', STREAM_FILTER_WRITE);
var_dump(fwrite($view, 'one'), fsync($view), fwrite($view, 'two'));
stream_filter_remove($filter);
var_dump(fdatasync($view), fwrite($view, '.'));
fclose($view);
rewind($log);
var_dump(stream_get_contents($log));
fclose($log);
?>
--EXPECT--
string(1) "r"
int(1)
int(7)
int(6)
bool(true)
int(1)
int(1)
int(0)
int(0)
string(2) "ec"
int(0)
bool(true)
string(7) "record
"
string(1) "q"
fsync(): 4 bytes of buffered data lost during stream conversion! (unread=4)
fdatasync(): 4 bytes of buffered data lost during stream conversion! (unread=4)
bool(false)
bool(false)
string(4) "ueue"
int(0)
string(0) ""
int(2)
string(2) "ok"
string(0) ""
bool(true)
int(3)
bool(true)
int(3)
bool(true)
int(1)
string(7) "ONETWO."
