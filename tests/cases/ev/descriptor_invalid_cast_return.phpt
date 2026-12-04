--TEST--
EvIo rejects a stale descriptor handoff and can retry once the stream is available
--EXTENSIONS--
ev
--INI--
display_errors=1
log_errors=0
--FILE--
<?php
final class DescriptorHandoff {
    public $context;
    public static $fallback;
    public static $result;
    public static bool $failOnProbe;
    public static int $calls = 0;

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_flush(): bool { return true; }
    public function stream_cast($kind): mixed {
        $call = ++self::$calls;
        echo "cast $kind #$call\n";
        if ($kind !== STREAM_CAST_FOR_SELECT) {
            return self::$fallback;
        }
        return self::$failOnProbe || $call === 2 ? self::$result : self::$fallback;
    }
}

stream_wrapper_register('evhandoff', DescriptorHandoff::class);
[$socket, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
DescriptorHandoff::$fallback = $socket;
$wrapper = fopen('evhandoff://incoming', 'r');
$callback = static function (): void {};
$closed = tmpfile();
fclose($closed);
$context = stream_context_create();

DescriptorHandoff::$failOnProbe = false;
foreach (['boolean' => true, 'closed' => $closed, 'context' => $context] as $label => $bad) {
    echo "$label\n";
    DescriptorHandoff::$result = $bad;
    DescriptorHandoff::$calls = 0;
    try {
        EvIo::createStopped($wrapper, Ev::READ, $callback);
        echo "unexpected watcher result\n";
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}

echo "stream_select\n";
DescriptorHandoff::$failOnProbe = true;
DescriptorHandoff::$result = $context;
DescriptorHandoff::$calls = 0;
$read = [$wrapper];
$write = $except = null;
try {
    stream_select($read, $write, $except, 0);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n", $error->getPrevious()->getMessage(), "\n";
}

echo "retry\n";
DescriptorHandoff::$result = $socket;
DescriptorHandoff::$calls = 0;
fwrite($peer, 'payload');
$read = ['incoming' => $wrapper];
$ready = stream_select($read, $write, $except, 0);
echo "ready=$ready key=", array_key_first($read), "\n";

DescriptorHandoff::$result = [];
DescriptorHandoff::$calls = 0;
$watcher = EvIo::createStopped($wrapper, Ev::READ, $callback);
$view = $watcher->fd;
echo fread($view, 7), "\n";
?>
--EXPECTF--
boolean
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in %s on line %d

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in %s on line %d
EvIo::createStopped(): supplied argument is not a valid stream resource
closed
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in %s on line %d

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in %s on line %d
EvIo::createStopped(): supplied resource is not a valid stream resource
context
cast 3 #1
cast 3 #2

Warning: EvIo::createStopped(): DescriptorHandoff::stream_cast must return a stream resource in %s on line %d

Warning: EvIo::createStopped(): Cannot represent a stream of type user-space as a select()able descriptor in %s on line %d
EvIo::createStopped(): supplied resource is not a valid stream resource
stream_select
cast 3 #1

Warning: stream_select(): DescriptorHandoff::stream_cast must return a stream resource in %s on line %d

Warning: stream_select(): Cannot represent a stream of type user-space as a select()able descriptor in %s on line %d
No stream arrays were passed
stream_select(): supplied resource is not a valid stream resource
retry
cast 3 #1
cast 3 #2
ready=1 key=incoming
cast 3 #1
cast 0 #2
cast 0 #3
payload
