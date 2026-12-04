--TEST--
EvIo preserves read-filter data and shared offsets when Linux synchronizes a file stream
--EXTENSIONS--
ev
--SKIPIF--
<?php
if (PHP_OS_FAMILY !== 'Linux') die('skip needs the Linux stream-backed stdio cast');
?>
--FILE--
<?php
class AuditLogFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            printf("filter at=%d eof=%d length=%d\n",
                ftell($this->stream), feof($this->stream), $bucket->datalen);
            $meta = stream_get_meta_data($this->stream);
            printf("stream=%s mode=%s unread=%d size=%d\n",
                $meta['stream_type'], $meta['mode'], $meta['unread_bytes'], fstat($this->stream)['size']);
            $consumed += $bucket->datalen;
            $bucket->data = strtoupper($bucket->data);
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('ev-audit-log', AuditLogFilter::class);
$file = tmpfile();
fwrite($file, str_repeat('abcdefgh', 3000));
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
$filter = stream_filter_append($view, 'ev-audit-log', STREAM_FILTER_READ);
fseek($view, 8100);

var_dump(fsync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fread($view, 2), ftell($view), ftell($watcher->fd));
var_dump(fseek($view, 0, SEEK_CUR), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);
var_dump(fread($view, 2), ftell($view), ftell($watcher->fd));
var_dump(fdatasync($view), ftell($view), ftell($watcher->fd),
    stream_get_meta_data($view)['unread_bytes']);

stream_filter_remove($filter);
fclose($view);
var_dump(fseek($file, 0), fread($file, 2));
fclose($file);
?>
--EXPECT--
filter at=0 eof=0 length=8192
stream=STDIO mode=r unread=0 size=24000
bool(true)
int(8100)
int(8192)
int(92)
string(2) "EF"
int(8102)
int(8192)
int(0)
int(8102)
int(8102)
int(0)
filter at=8102 eof=0 length=8192
stream=STDIO mode=r unread=0 size=24000
string(2) "GH"
int(8104)
int(16294)
bool(true)
int(8104)
int(8104)
int(0)
int(0)
string(2) "ab"
