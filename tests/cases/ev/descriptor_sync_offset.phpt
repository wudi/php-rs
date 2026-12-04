--TEST--
Synced EvIo file views share the offset left by native stdio read-ahead
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (!in_array(PHP_OS_FAMILY, ['Darwin', 'Linux'], true)) die('skip needs the Darwin or Linux stdio backend');
?>
--FILE--
<?php
$file = tmpfile();
$block = fstat($file)['blksize'];
if (PHP_OS_FAMILY === 'Linux') {
    $block = min(8192, $block);
}
fwrite($file, str_repeat('abcdefgh', $block));
fseek($file, 123);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_set_chunk_size($view, 32);
var_dump(fsync($view), fread($view, 2), ftell($view), ftell($watcher->fd) === 123 + $block);

var_dump(fseek($view, 104), fread($view, 2), ftell($view));
var_dump(ftell($watcher->fd) === $block);
var_dump(stream_set_read_buffer($view, 0),
    fread($view, 32) === substr(str_repeat('abcdefgh', 5), 2, 32),
    ftell($view), stream_get_meta_data($view)['unread_bytes']);
fclose($view);
var_dump(ftell($watcher->fd) === $block, fseek($file, 0), fread($file, 2));
fclose($file);
?>
--EXPECT--
bool(true)
string(2) "de"
int(125)
bool(true)
int(0)
string(2) "ab"
int(106)
bool(true)
int(0)
bool(true)
int(138)
int(0)
bool(true)
int(0)
string(2) "ab"
