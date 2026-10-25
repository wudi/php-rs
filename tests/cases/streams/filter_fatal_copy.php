<?php
// bug78506: a filter that returns PSFS_ERR_FATAL borks the source stream, and
// stream_copy_to_stream reports the read failure as false (streams.c:1822).
class MyFilter extends php_user_filter
{
    public function filter($in, $out, &$consumed, $closing): int
    {
        stream_bucket_make_writeable($in);
        return PSFS_ERR_FATAL;
    }
}
stream_filter_register('fatalcopy', MyFilter::class);
$src = fopen('php://memory', 'rb+');
fwrite($src, 'Test data');
rewind($src);
stream_filter_prepend($src, 'fatalcopy', STREAM_FILTER_READ);
var_dump(stream_copy_to_stream($src, fopen('php://memory', 'wb')));
var_dump(fread($src, 10));
