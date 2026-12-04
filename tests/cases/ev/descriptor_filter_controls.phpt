--TEST--
EvIo read filters can shrink a journal file and switch a live socket to nonblocking reads
--EXTENSIONS--
ev
--FILE--
<?php
class JournalRecordFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_is_local($stream), stream_isatty($stream));
            try {
                ftruncate($stream, -1);
            } catch (ValueError $error) {
                echo $error->getMessage(), "\n";
            }
            var_dump(ftruncate($stream, $bucket->datalen), ftell($stream));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class RequestHeaderFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(stream_get_meta_data($stream)['blocked']);
            var_dump(stream_set_timeout($stream, 0, 1000));
            var_dump(stream_set_blocking($stream, false));
            var_dump(stream_get_meta_data($stream)['blocked']);
            var_dump(ftruncate($stream, 0));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-record', JournalRecordFilter::class);
stream_filter_register('request-header', RequestHeaderFilter::class);

$journal = tmpfile();
fwrite($journal, "ready\npartial record");
rewind($journal);
$watcher = EvIo::createStopped($journal, Ev::READ, static function (): void {});
$stream = $watcher->fd;
stream_set_chunk_size($stream, 6);
stream_filter_append($stream, 'journal-record', STREAM_FILTER_READ);
var_dump(fread($stream, 6), ftell($stream));
var_dump(fstat($journal)['size']);
fclose($stream);
fclose($journal);

[$receiver, $sender] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher): void {
    $stream = $watcher->fd;
    stream_filter_append($stream, 'request-header', STREAM_FILTER_READ);
    var_dump(fread($stream, 4), fread($stream, 4), feof($stream));
    fclose($stream);
    $watcher->stop();
});
fwrite($sender, 'PING');
$loop->run(Ev::RUN_NOWAIT);
var_dump(stream_get_meta_data($receiver)['blocked']);
fclose($receiver);
fclose($sender);
?>
--EXPECT--
bool(false)
bool(false)
ftruncate(): Argument #2 ($size) must be greater than or equal to 0
bool(true)
int(0)
string(6) "ready
"
int(6)
int(6)
bool(true)
bool(false)
bool(true)
bool(false)
bool(false)
string(4) "PING"
string(0) ""
bool(false)
bool(true)
