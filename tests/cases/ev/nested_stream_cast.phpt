--TEST--
EvIo uses the correct readiness descriptor through nested user-stream casts
--EXTENSIONS--
ev
--FILE--
<?php
final class NestedDescriptorWrapper {
    public $context;
    public static array $routes = [];
    public static $protectedStream;
    private string $layer;

    public function stream_open($path, $mode, $options, &$opened) {
        $this->layer = substr($path, strlen('evecast://'));
        return true;
    }

    public function stream_cast($mode) {
        echo "$this->layer cast=$mode\n";
        if ($this->layer === 'inner') {
            var_dump(fclose(self::$protectedStream));
        }
        return self::$routes[$this->layer][$mode] ?? false;
    }

    public function stream_flush() { echo "$this->layer flush\n"; return true; }
    public function stream_seek($offset, $whence) { echo "$this->layer seek=$offset,$whence\n"; return true; }
    public function stream_tell() { echo "$this->layer tell\n"; return 0; }
}

function watchPing($stream, $peer): void {
    $watcher = EvIo::createStopped($stream, Ev::READ, static function (EvIo $watcher): void {
        $view = $watcher->fd;
        echo 'received ', fread($view, 4), "\n";
        fclose($view);
        $watcher->stop();
    });
    fwrite($peer, 'ping');
    $watcher->start();
    Ev::run(Ev::RUN_NOWAIT);
    $watcher->stop();
}

stream_wrapper_register('evecast', NestedDescriptorWrapper::class);
set_error_handler(static function (int $level, string $message): bool {
    echo $message, "\n";
    return true;
});

[$filtered, $filteredPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$fallback, $fallbackPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
stream_filter_append($filtered, 'string.toupper', STREAM_FILTER_READ);
NestedDescriptorWrapper::$routes['route'] = [STREAM_CAST_FOR_SELECT => $filtered, STREAM_CAST_AS_STREAM => $fallback];
$route = fopen('evecast://route', 'r');
watchPing($route, $fallbackPeer);

[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$inner = fopen('evecast://inner', 'r');
NestedDescriptorWrapper::$routes['inner'] = [STREAM_CAST_AS_STREAM => $source];
NestedDescriptorWrapper::$routes['outer'] = [STREAM_CAST_AS_STREAM => $inner];
$outer = fopen('evecast://outer', 'r');
NestedDescriptorWrapper::$protectedStream = $outer;
watchPing($outer, $peer);
var_dump(fclose($outer));

[$buffered, $bufferedPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
fwrite($bufferedPeer, 'ping');
echo fread($buffered, 1), "\n";
NestedDescriptorWrapper::$routes['buffer'] = [STREAM_CAST_FOR_SELECT => $buffered];
$wrapper = fopen('evecast://buffer', 'r');
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
var_dump($watcher instanceof EvIo);
echo fread($buffered, 3), "\n";
restore_error_handler();
?>
--EXPECT--
route cast=3
EvIo::createStopped(): Cannot cast a filtered stream on this system
route cast=0
route flush
route seek=0,0
route tell
route cast=0
received ping
outer cast=3
outer cast=0
inner cast=0
fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
outer flush
outer seek=0,0
outer tell
outer cast=0
inner flush
inner seek=0,0
inner tell
inner cast=0
fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
received ping
bool(true)
p
buffer cast=3
EvIo::createStopped(): 3 bytes of buffered data lost during stream conversion!
buffer cast=3
EvIo::createStopped(): 3 bytes of buffered data lost during stream conversion!
bool(true)
ing
