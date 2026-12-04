--TEST--
EvIo applies a stream handoff to the watcher rebuilt during descriptor casting
--EXTENSIONS--
ev
--FILE--
<?php
class HandoffStream {
    public $context;
    public static EvIo $watcher;
    public static $temporary;
    public static $next;
    public static bool $rebuilt = false;

    public function stream_open($path, $mode, $options, &$openedPath): bool {
        return true;
    }

    public function stream_cast($mode) {
        if (!self::$rebuilt) {
            self::$rebuilt = true;
            echo "rebuild io\n";
            self::$watcher->__construct(self::$temporary, Ev::WRITE, static function (EvIo $io, int $events): void {
                echo 'io event=', $events, ' data=', $io->data, "\n";
                $io->stop();
            }, 'replacement');
            self::$watcher->stop();
        }
        return self::$next;
    }
}

[$first, $firstPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$temporary, $temporaryPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
[$next, $nextPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($first, Ev::READ, static function (): void {
    echo "original io\n";
});
HandoffStream::$watcher = $watcher;
HandoffStream::$temporary = $temporary;
HandoffStream::$next = $next;

stream_wrapper_register('evhandoff', HandoffStream::class);
$stream = fopen('evhandoff://next', 'r');
$watcher->set($stream, Ev::READ);
echo 'event mask=', $watcher->events & (Ev::READ | Ev::WRITE), "\n";
$watcher->start();
fwrite($nextPeer, 'ready');
Ev::run(Ev::RUN_NOWAIT);
$watcher->stop();

fclose($stream);
stream_wrapper_unregister('evhandoff');
foreach ([$first, $firstPeer, $temporary, $temporaryPeer, $next, $nextPeer] as $socket) {
    fclose($socket);
}
--EXPECT--
rebuild io
event mask=1
io event=1 data=replacement
