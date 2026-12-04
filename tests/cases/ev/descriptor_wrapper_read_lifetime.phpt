--TEST--
EvIo can deliver a packet while a wrapper protects seek and read cleanup from closure
--EXTENSIONS--
ev
--FILE--
<?php
final class ReadPacket {
    public function __construct(private string $bytes) {}

    public function __toString(): string {
        PacketStream::tryClose('string');
        return $this->bytes;
    }

    public function __destruct() {
        PacketStream::tryClose('result');
    }
}

final class PacketStream {
    public $context;
    public static $wrapper;
    public static $socket;

    public static function tryClose(string $phase): void {
        echo "$phase close=";
        var_dump(fclose(self::$wrapper));
    }

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_flush(): bool { return true; }
    public function stream_seek($offset, $whence): bool { return true; }

    public function stream_cast($mode): mixed {
        echo "cast=$mode\n";
        return $mode === STREAM_CAST_FOR_SELECT ? false : self::$socket;
    }

    public function stream_tell(): int {
        self::tryClose('tell');
        return 0;
    }

    public function stream_read($count): ReadPacket {
        return new ReadPacket(fread(self::$socket, $count) . '!');
    }

    public function stream_eof(): bool {
        self::tryClose('eof');
        return false;
    }
}

set_error_handler(static function (int $level, string $message): bool { echo $message, "\n"; return true; });
stream_wrapper_register('evpacket', PacketStream::class);
[PacketStream::$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$wrapper = PacketStream::$wrapper = fopen('evpacket://incoming', 'r');
stream_set_chunk_size($wrapper, 1);
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher) use ($wrapper): void {
    $packet = fread($wrapper, 7);
    echo "packet=$packet\n";
    $watcher->stop();
});
fwrite($peer, 'payload');
$watcher->start();
Ev::run(Ev::RUN_NOWAIT);
$watcher->stop();
PacketStream::tryClose('after');
restore_error_handler();
?>
--EXPECT--
cast=3
cast=0
tell close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
cast=0
string close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
result close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
fread(): PacketStream::stream_read - read 1 bytes more data than requested (8 read, 7 max) - excess data will be lost
eof close=fclose(): cannot close the provided stream, as it must not be manually closed
bool(false)
packet=payload
after close=bool(true)
