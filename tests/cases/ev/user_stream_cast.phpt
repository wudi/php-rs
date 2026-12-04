--TEST--
EvIo probes a user stream for select readiness and falls back to a regular descriptor
--EXTENSIONS--
ev
--FILE--
<?php
class DescriptorWrapper
{
    public $context;
    public static $descriptor;
    public static bool $selectable;

    public function stream_open($path, $mode, $options, &$opened_path)
    {
        return true;
    }

    public function stream_flush()
    {
        echo "flush\n";
        return true;
    }

    public function stream_seek($offset, $whence)
    {
        echo "seek=$offset,$whence\n";
        return true;
    }

    public function stream_tell()
    {
        echo "tell\n";
        return 0;
    }

    public function stream_cast($mode)
    {
        echo "cast=$mode\n";
        if ($mode === STREAM_CAST_FOR_SELECT && !self::$selectable) {
            return false;
        }
        return self::$descriptor;
    }
}

stream_wrapper_register('evdescriptor', DescriptorWrapper::class);
DescriptorWrapper::$descriptor = tmpfile();
fwrite(DescriptorWrapper::$descriptor, 'data');
foreach ([true, false] as $selectable) {
    DescriptorWrapper::$selectable = $selectable;
    $stream = fopen('evdescriptor://file', 'r');
    $watcher = EvIo::createStopped($stream, Ev::READ, static function () {});
    $view = $watcher->fd;
    var_dump(fstat($view)['size']);
    fclose($view);
    fclose($stream);
}
fclose(DescriptorWrapper::$descriptor);

[DescriptorWrapper::$descriptor, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
DescriptorWrapper::$selectable = true;
$stream = fopen('evdescriptor://socket', 'r');
$watcher = EvIo::createStopped($stream, Ev::READ, static function () {});
$view = $watcher->fd;
var_dump(stream_get_meta_data($view)['blocked']);
fwrite($view, 'ok');
echo fread($peer, 2), "\n";
fclose($view);
fclose($stream);
fclose(DescriptorWrapper::$descriptor);
fclose($peer);
?>
--EXPECT--
cast=3
cast=3
int(4)
cast=3
cast=0
flush
seek=0,0
tell
cast=0
int(4)
cast=3
cast=3
bool(true)
ok
