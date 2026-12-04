--TEST--
EvIo write filters can inspect a log during writes and when sync or seek flushes the filter
--EXTENSIONS--
ev
--FILE--
<?php
class InspectLogWrites extends php_user_filter
{
    private string $pending = '';

    public function filter($in, $out, &$consumed, $closing): int
    {
        $received = false;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $received = true;
            $consumed += $bucket->datalen;
            $this->pending .= $bucket->data;
        }
        if ($this->pending !== '') {
            $meta = stream_get_meta_data($this->stream);
            printf("%s stream=%s position=%d size=%d\n", $received ? 'write' : 'flush',
                $meta['stream_type'], ftell($this->stream), fstat($this->stream)['size']);
        }
        if ($received) {
            return PSFS_FEED_ME;
        }
        if ($this->pending !== '') {
            stream_bucket_append($out, stream_bucket_new($this->stream, $this->pending));
            $this->pending = '';
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('inspect-log-writes', InspectLogWrites::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_filter_append($view, 'inspect-log-writes', STREAM_FILTER_WRITE);
var_dump(fwrite($view, 'first'), fsync($view));
var_dump(fwrite($view, 'second'), rewind($view), fread($view, 11));
fclose($view);
fclose($file);
?>
--EXPECT--
write stream=STDIO position=0 size=0
flush stream=STDIO position=0 size=0
int(5)
bool(true)
write stream=STDIO position=5 size=5
flush stream=STDIO position=5 size=5
int(6)
bool(true)
string(11) "firstsecond"
