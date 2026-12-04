--TEST--
EvIo read filters can inspect live file and socket metadata from inside their callbacks
--EXTENSIONS--
ev
--FILE--
<?php
class InspectEventStream extends php_user_filter
{
    public static $log;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_get_meta_data($stream));
            $stat = fstat($stream);
            if (self::$log !== null) {
                var_dump(($stat['mode'] & 0170000) === 0100000, $stat['size']);
                ftruncate(self::$log, $stat['size'] + 4);
                var_dump(fstat($stream)['size']);
            } else {
                var_dump(($stat['mode'] & 0170000) === 0140000);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('inspect-event-stream', InspectEventStream::class);
$log = tmpfile();
InspectEventStream::$log = $log;
fwrite($log, 'event-data');
rewind($log);
$watcher = EvIo::createStopped($log, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'inspect-event-stream', STREAM_FILTER_READ);
var_dump(fread($view, 5), fstat($log)['size']);
fclose($view);
InspectEventStream::$log = null;
fclose($log);

[$receiver, $sender] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher, int $events): void {
    var_dump($events === Ev::READ);
    $stream = $watcher->fd;
    stream_set_blocking($stream, false);
    stream_filter_append($stream, 'inspect-event-stream', STREAM_FILTER_READ);
    var_dump(fread($stream, 5));
    fclose($stream);
    $watcher->stop();
});
fwrite($sender, 'ready');
$loop->run(Ev::RUN_NOWAIT);
fclose($receiver);
fclose($sender);
?>
--EXPECT--
array(7) {
  ["timed_out"]=>
  bool(false)
  ["blocked"]=>
  bool(true)
  ["eof"]=>
  bool(false)
  ["stream_type"]=>
  string(5) "STDIO"
  ["mode"]=>
  string(1) "r"
  ["unread_bytes"]=>
  int(0)
  ["seekable"]=>
  bool(true)
}
bool(true)
int(10)
int(14)
string(5) "event"
int(14)
bool(true)
array(7) {
  ["timed_out"]=>
  bool(false)
  ["blocked"]=>
  bool(false)
  ["eof"]=>
  bool(false)
  ["stream_type"]=>
  string(5) "STDIO"
  ["mode"]=>
  string(1) "r"
  ["unread_bytes"]=>
  int(0)
  ["seekable"]=>
  bool(false)
}
bool(true)
string(5) "ready"
