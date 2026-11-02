<?php
// A write filter that fails makes fwrite() return false: streams.c:1322
// sets consumed to -1 on PSFS_ERR_FATAL and file.c:1011 returns false.
class FailingFilter extends php_user_filter {
    public function filter($in, $out, &$consumed, bool $closing): int {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
        }
        return PSFS_ERR_FATAL;
    }
}
stream_filter_register('fail.write', FailingFilter::class);

$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'fail.write', STREAM_FILTER_WRITE);
var_dump(fwrite($f, 'hello'));
fclose($f);

// convert.iconv with an invalid UTF-8 byte fails the same way, and the bytes
// already accepted stay in the stream
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.UTF-16BE', STREAM_FILTER_WRITE);
var_dump(fwrite($f, 'ok'));
var_dump(@fwrite($f, "\xFF"));
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);
