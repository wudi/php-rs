<?php
// A userland php_user_filter: the filter() callback sees the bucket brigade,
// $this->stream and the closing flag, and onClose runs when the filter goes
// away (user_filters.c:196, :107).
class Up extends php_user_filter
{
    public function onCreate(): bool
    {
        echo "onCreate {$this->filtername} ", var_export($this->params, true), "\n";
        return true;
    }

    public function filter($in, $out, &$consumed, $closing): int
    {
        $n = 0;
        while ($bucket = stream_bucket_make_writeable($in)) {
            $n += $bucket->datalen;
            $consumed += $bucket->datalen;
            $bucket->data = strtoupper($bucket->data);
            stream_bucket_append($out, $bucket);
        }
        echo "filter in=$n closing=", var_export($closing, true),
            " eof=", var_export(feof($this->stream), true), "\n";
        return PSFS_PASS_ON;
    }

    public function onClose(): void
    {
        echo "onClose\n";
    }
}

// a filter whose onCreate() returns false is never attached
class Off extends php_user_filter
{
    public function onCreate(): bool
    {
        return false;
    }
}

stream_filter_register('up', 'Up');
stream_filter_register('off', 'Off');

$h = fopen('php://temp', 'w+');
fwrite($h, "hello world");
rewind($h);
var_dump(stream_filter_append($h, 'up', STREAM_FILTER_READ, ['x' => 1]) !== false);
var_dump(fread($h, 5));
var_dump(fread($h, 100));
fclose($h);

// removing a filter runs onClose and stops it from filtering later reads
$h = fopen('php://temp', 'w+');
fwrite($h, "abcdef");
rewind($h);
$f = stream_filter_append($h, 'up', STREAM_FILTER_READ);
var_dump(fread($h, 2));
var_dump(stream_filter_remove($f));
var_dump(fread($h, 100));
fclose($h);

// FEED_ME keeps the data until the filter passes something on
class Lines extends php_user_filter
{
    private string $buf = '';

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $this->buf .= $bucket->data;
            $consumed += $bucket->datalen;
        }
        $ret = PSFS_FEED_ME;
        while (($p = strpos($this->buf, "\n")) !== false) {
            $line = substr($this->buf, 0, $p);
            $this->buf = substr($this->buf, $p + 1);
            stream_bucket_append($out, stream_bucket_new($this->stream, strrev($line) . "\n"));
            $ret = PSFS_PASS_ON;
        }
        if ($closing && $this->buf !== '') {
            stream_bucket_append($out, stream_bucket_new($this->stream, strrev($this->buf)));
            $this->buf = '';
            $ret = PSFS_PASS_ON;
        }
        return $ret;
    }
}

stream_filter_register('lines', 'Lines');
$h = fopen('php://temp', 'w+');
fwrite($h, "one\ntwo\nthree");
rewind($h);
stream_filter_append($h, 'lines', STREAM_FILTER_READ);
echo stream_get_contents($h);
fclose($h);

// an onCreate() that returns false means append() fails
$h = fopen('php://temp', 'w+');
var_dump(stream_filter_append($h, 'off'));
fclose($h);

// the base class bodies
$base = new php_user_filter();
var_dump($base->onCreate());
try {
    $base->filter(null, null, $consumed, false);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
