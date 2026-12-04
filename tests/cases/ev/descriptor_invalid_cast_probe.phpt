--TEST--
EvIo stops probing a wrapper after a truthy return fails stream validation
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_OS_FAMILY !== 'Darwin') die('skip PECL may enter the fopencookie fallback with an exception pending');
?>
--FILE--
<?php
final class ProbeHandoff {
    public $context;
    public static $result;
    public static $fallback;

    public function stream_open($path, $mode, $options, &$opened): bool { return true; }
    public function stream_cast($kind): mixed {
        echo "cast $kind\n";
        return $kind === STREAM_CAST_FOR_SELECT ? self::$result : self::$fallback;
    }
}

stream_wrapper_register('evprobe', ProbeHandoff::class);
ProbeHandoff::$fallback = tmpfile();
$wrapper = fopen('evprobe://incoming', 'r');
$closed = tmpfile();
fclose($closed);
foreach ([true, $closed, stream_context_create()] as $bad) {
    ProbeHandoff::$result = $bad;
    try {
        EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
        echo "unexpected watcher result\n";
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
}
?>
--EXPECT--
cast 3
EvIo::createStopped(): supplied argument is not a valid stream resource
cast 3
EvIo::createStopped(): supplied resource is not a valid stream resource
cast 3
EvIo::createStopped(): supplied resource is not a valid stream resource
