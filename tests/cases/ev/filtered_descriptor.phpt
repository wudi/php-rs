--TEST--
EvIo can watch a file stream after its PHP filter has been removed
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_OS_FAMILY !== 'Darwin') die('skip requires the Darwin PHP stream cast behavior');
?>
--FILE--
<?php
$stream = tmpfile();
fwrite($stream, 'data');
$filter = stream_filter_append($stream, 'string.toupper', STREAM_FILTER_READ);
$callback = static function (): void {};
var_dump(EvIo::createStopped($stream, Ev::READ, $callback));

stream_filter_remove($filter);
$io = EvIo::createStopped($stream, Ev::READ, $callback);
$descriptor = $io->fd;
var_dump(fstat($descriptor)['size']);
fclose($descriptor);
fclose($stream);
?>
--EXPECT--
NULL
int(4)
