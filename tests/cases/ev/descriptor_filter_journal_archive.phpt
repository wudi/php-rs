--TEST--
An EvIo filter can configure the live journal, scan a record, and archive the stream
--EXTENSIONS--
ev
--FILE--
<?php
class JournalFlushObserver extends php_user_filter
{
    public static $destination;
    public static array $positions = [];

    public function filter($in, $out, &$consumed, $closing): int
    {
        if (!$closing && self::$destination !== null) {
            self::$positions[] = ftell(self::$destination);
        }
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

class JournalArchiveFilter extends php_user_filter
{
    private bool $first = true;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            if ($this->first) {
                $this->first = false;
                $stream = $this->stream;
                $operation = $this->params;
                if ($operation === 'scan') {
                    var_dump(stream_context_get_options($stream));
                    var_dump(stream_context_set_option($stream, 'journal', 'source', 'worker'));
                    var_dump(stream_context_get_params($stream)['options']);
                    var_dump(fscanf($stream, '%d %s'));
                } else {
                    $rewindsDescriptor = PHP_OS_FAMILY === 'Linux' && $operation !== 'memory';
                    $expected = $rewindsDescriptor ? "start\n42 ready\n" : "42 ready\n";
                    if ($operation === 'path') {
                        $path = tempnam(sys_get_temp_dir(), 'ev-archive');
                        try {
                            $copied = file_put_contents($path, $stream);
                            $contents = file_get_contents($path);
                        } finally {
                            unlink($path);
                        }
                    } else {
                        $destination = $operation === 'memory' ? fopen('php://memory', 'w+') : tmpfile();
                        JournalFlushObserver::$destination = $destination;
                        var_dump(stream_copy_to_stream($stream, $destination, 0), ftell($stream));
                        if ($operation === 'stream') {
                            var_dump(JournalFlushObserver::$positions === []);
                        }
                        $copied = stream_copy_to_stream($stream, $destination);
                        JournalFlushObserver::$destination = null;
                        if ($operation === 'stream') {
                            $positions = PHP_OS_FAMILY === 'Linux' ? [0] : [];
                            var_dump(JournalFlushObserver::$positions === $positions);
                        }
                        rewind($destination);
                        $contents = stream_get_contents($destination);
                        fclose($destination);
                    }
                    var_dump($copied === strlen($expected), $contents === $expected);
                }
                $offset = PHP_OS_FAMILY === 'Linux' && in_array($operation, ['path', 'stream']) ? 15 : 9;
                var_dump(ftell($stream) === $offset);
            }
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('journal-archive', JournalArchiveFilter::class);
stream_filter_register('journal-flush-observer', JournalFlushObserver::class);
foreach (['scan', 'path', 'stream', 'memory'] as $operation) {
    echo $operation, "\n";
    $file = tmpfile();
    fwrite($file, "start\n42 ready\n");
    rewind($file);
    $watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
    $journal = $watcher->fd;
    stream_set_chunk_size($journal, 6);
    if ($operation === 'stream') {
        stream_filter_append($journal, 'journal-flush-observer', STREAM_FILTER_WRITE);
    }
    stream_filter_append($journal, 'journal-archive', STREAM_FILTER_READ, $operation);
    var_dump(fread($journal, 6));
    $offset = PHP_OS_FAMILY === 'Linux' && in_array($operation, ['path', 'stream']) ? 21 : 15;
    var_dump(ftell($journal) === $offset);
    fclose($journal);
    fclose($file);
}

echo "plain copy\n";
$file = tmpfile();
fwrite($file, 'abcdefgh');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$journal = $watcher->fd;
$archive = tmpfile();
fwrite($archive, 'abcde');
fseek($journal, 2);
fseek($archive, 1);
var_dump(stream_copy_to_stream($journal, $archive, 3), ftell($journal), ftell($archive));
rewind($archive);
var_dump(stream_get_contents($archive));
fclose($journal);
fclose($file);
fclose($archive);

echo "socket copy\n";
[$source, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
stream_set_chunk_size($source, 2);
fwrite($peer, 'abcdef');
stream_socket_shutdown($peer, STREAM_SHUT_WR);
$file = tmpfile();
$watcher = EvIo::createStopped($file, Ev::WRITE, static function (): void {});
$journal = $watcher->fd;
var_dump(stream_copy_to_stream($source, $journal), ftell($journal));
rewind($file);
var_dump(stream_get_contents($file));
fclose($journal);
fclose($file);
fclose($source);
fclose($peer);
?>
--EXPECT--
scan
array(0) {
}
bool(true)
array(1) {
  ["journal"]=>
  array(1) {
    ["source"]=>
    string(6) "worker"
  }
}
array(2) {
  [0]=>
  int(42)
  [1]=>
  string(5) "ready"
}
bool(true)
string(6) "start
"
bool(true)
path
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
stream
int(0)
int(0)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
memory
int(0)
int(0)
bool(true)
bool(true)
bool(true)
string(6) "start
"
bool(true)
plain copy
int(3)
int(5)
int(4)
string(5) "acdee"
socket copy
int(6)
int(6)
string(6) "abcdef"
