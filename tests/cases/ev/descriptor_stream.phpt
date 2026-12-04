--TEST--
EvIo exposes borrowed streams for sockets and files
--EXTENSIONS--
ev
--FILE--
<?php
[$side, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
$watcher = EvIo::createStopped($side, Ev::READ, static function () {});
$view = $watcher->fd;
$meta = stream_get_meta_data($view);
var_dump($meta['stream_type'], $meta['blocked'], $meta['seekable']);
var_dump(stream_set_blocking($view, false), stream_get_meta_data($view)['blocked'], stream_get_meta_data($side)['blocked']);
var_dump(fwrite($view, 'hello'), fread($peer, 5));
fclose($view);
var_dump(fwrite($side, 'ok'), fread($peer, 2));
$view = $watcher->fd;
fclose($side);
var_dump(is_resource($view), @fwrite($view, '?'));
fclose($view);
fclose($peer);

$file = tmpfile();
fwrite($file, 'data');
$fileWatcher = EvIo::createStopped($file, Ev::READ, static function () {});
$fileView = $fileWatcher->fd;
var_dump(ftell($fileView), fstat($fileView)['size'], flock($fileView, LOCK_EX | LOCK_NB));
var_dump(fseek($fileView, 0), fread($fileView, 4), fsync($fileView));
flock($fileView, LOCK_UN);
fclose($fileView);
fclose($file);
?>
--EXPECT--
string(5) "STDIO"
bool(true)
bool(false)
bool(true)
bool(false)
bool(true)
int(5)
string(5) "hello"
int(2)
string(2) "ok"
bool(true)
bool(false)
int(4)
int(4)
bool(true)
int(0)
string(4) "data"
bool(true)
