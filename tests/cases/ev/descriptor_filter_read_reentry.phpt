--TEST--
EvIo journal filters can reposition and read ahead on their own stream
--EXTENSIONS--
ev
--FILE--
<?php
class JournalReplayFilter extends php_user_filter
{
    private bool $first = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $stream = $this->stream;
            var_dump(ftell($stream));
            if ($this->first) {
                $this->first = false;
                var_dump(
                    stream_set_chunk_size($stream, 6),
                    stream_set_read_buffer($stream, 0),
                    fseek($stream, 0, SEEK_SET)
                );
            } else {
                var_dump(rewind($stream));
            }
            var_dump(ftell($stream));
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalLookaheadFilter extends php_user_filter
{
    private bool $lookahead = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            echo "record ", $bucket->data, "\n";
            if ($this->lookahead) {
                $this->lookahead = false;
                $stream = $this->stream;
                var_dump(fread($stream, 2), ftell($stream));
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-replay', JournalReplayFilter::class);
stream_filter_register('journal-lookahead', JournalLookaheadFilter::class);

$file = tmpfile();
fwrite($file, 'abcdef');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
stream_filter_append($journal, 'journal-replay', STREAM_FILTER_READ);
var_dump(fread($journal, 4), ftell($journal));
var_dump(fread($journal, 4), ftell($journal));
fclose($journal);
fclose($file);

$file = tmpfile();
fwrite($file, 'abcdefghijkl');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
stream_set_chunk_size($journal, 4);
stream_filter_append($journal, 'journal-lookahead', STREAM_FILTER_READ);
var_dump(fread($journal, 4), ftell($journal));
var_dump(fread($journal, 4), ftell($journal));
fclose($journal);
fclose($file);
?>
--EXPECT--
int(0)
int(8192)
int(0)
int(0)
int(0)
string(4) "abcd"
int(4)
int(4)
bool(true)
int(0)
string(4) "efab"
int(4)
record abcd
record efgh
string(2) "ef"
int(2)
string(4) "ghab"
int(6)
record ijkl
string(4) "cdij"
int(10)
