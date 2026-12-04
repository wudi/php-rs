--TEST--
Socket imports and sends on filtered EvIo streams follow the cast and transport rules
--EXTENSIONS--
ev
sockets
--FILE--
<?php
class DescriptorSocketImportFilter extends php_user_filter
{
    public static ?EvIo $fileWatcher = null;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            set_error_handler(static function ($level, $message): bool {
                echo $message, "\n";
                return true;
            });
            try {
                var_dump(socket_import_stream($this->stream));
            } finally {
                restore_error_handler();
            }
            if (self::$fileWatcher !== null) {
                $rawView = self::$fileWatcher->fd;
                var_dump(ftell($rawView));
                fclose($rawView);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('descriptor-socket-import', DescriptorSocketImportFilter::class);
[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($source, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'descriptor-socket-import', STREAM_FILTER_READ);
fwrite($peer, 'PING');
var_dump(fread($view, 4));
fclose($view);
fclose($source);
fclose($peer);

$file = tmpfile();
fwrite($file, 'abcdefgh');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
DescriptorSocketImportFilter::$fileWatcher = $watcher;
$view = $watcher->fd;
stream_set_chunk_size($view, 4);
stream_filter_append($view, 'descriptor-socket-import', STREAM_FILTER_READ);
var_dump(fread($view, 4), ftell($view));
fclose($view);
fclose($file);

[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($source, Ev::WRITE, static function (): void {});
$view = $watcher->fd;
set_error_handler(static function ($level, $message): bool {
    echo $message, "\n";
    return true;
});
try {
    var_dump(stream_socket_sendto($view, 'data', 0, 'invalid'));
    var_dump(stream_socket_sendto($view, 'data'));
    stream_filter_append($view, 'string.toupper', STREAM_FILTER_WRITE);
    var_dump(stream_socket_sendto($view, 'data', STREAM_OOB));
    var_dump(stream_socket_sendto($view, 'data', 0, '127.0.0.1:9010'));
} finally {
    restore_error_handler();
}
stream_set_blocking($peer, false);
var_dump(fwrite($view, 'data'), fread($peer, 16));
fclose($view);
fclose($source);
fclose($peer);
?>
--EXPECT--
socket_import_stream(): Cannot cast a filtered stream on this system
bool(false)
string(4) "PING"
socket_import_stream(): Cannot cast a filtered stream on this system
bool(false)
int(0)
string(4) "abcd"
int(4)
stream_socket_sendto(): Failed to parse `invalid' into a valid network address
bool(false)
int(-1)
stream_socket_sendto(): Cannot write OOB data, or data to a targeted address on a filtered stream
int(-1)
stream_socket_sendto(): Cannot write OOB data, or data to a targeted address on a filtered stream
int(-1)
int(4)
string(4) "DATA"
