--TEST--
An EvIo write filter can prepend an audit marker and flush the live journal
--EXTENSIONS--
ev
--FILE--
<?php
class JournalPassThrough extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalAuditMarker extends php_user_filter
{
    private bool $marked = false;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            echo "filter ", $bucket->data, "\n";
            if (!$this->marked) {
                $this->marked = true;
                var_dump(fwrite($stream, 'N'), fflush($stream), ftell($stream));
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-pass-through', JournalPassThrough::class);
stream_filter_register('journal-audit-marker', JournalAuditMarker::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-pass-through', STREAM_FILTER_WRITE);
stream_filter_append($journal, 'journal-audit-marker', STREAM_FILTER_WRITE);
var_dump(fwrite($journal, 'abc'), ftell($journal), fflush($journal));
rewind($file);
var_dump(stream_get_contents($file));
fclose($journal);
fclose($file);

class JournalFlushStatus extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        $passedRecord = false;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $passedRecord = true;
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return $passedRecord || $closing ? PSFS_PASS_ON : PSFS_ERR_FATAL;
    }
}

stream_filter_register('journal-flush-status', JournalFlushStatus::class);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-flush-status', STREAM_FILTER_WRITE);
var_dump(fwrite($journal, 'record'), fflush($journal), ftell($journal));
fclose($journal);
rewind($file);
var_dump(stream_get_contents($file));
fclose($file);
?>
--EXPECT--
filter abc
filter N
int(1)
bool(true)
int(1)
int(3)
int(4)
bool(true)
string(4) "Nabc"
int(6)
bool(true)
int(6)
string(6) "record"
