<?php
// requires: bz2

// ---- compress.bzip2:// wrapper read
$c = bzcompress("wrapper payload line\n");
file_put_contents('/tmp/php-bz2-wrapper.bz2', $c);

$fp = fopen('compress.bzip2:///tmp/php-bz2-wrapper.bz2', 'r');
var_dump(stream_get_contents($fp));
fclose($fp);

$fp = fopen('/tmp/php-bz2-wrapper.bz2', 'rb');
var_dump(stream_get_meta_data($fp)['wrapper_type']);
var_dump(stream_get_meta_data($fp)['stream_type']);
fclose($fp);

// ---- wrapper write
$fp = fopen('compress.bzip2:///tmp/php-bz2-wrapw.bz2', 'w');
var_dump(fwrite($fp, "written through the wrapper\n"));
fclose($fp);
$fp = fopen('/tmp/php-bz2-wrapw.bz2', 'r');
var_dump(bzread($fp, 64));
fclose($fp);

// ---- wrapper errors
$fp = @fopen('compress.bzip2:///tmp/nonexistent-bz2-wrapper.bz2', 'r');
var_dump($fp);

// ---- stream functions on a bz2 handle
$fp = bzopen('/tmp/php-bz2-wrapper.bz2', 'r');
var_dump(get_resource_type($fp));
var_dump(fread($fp, 8));
var_dump(fseek($fp, 0));
var_dump(fread($fp, 8));
var_dump(stream_get_meta_data($fp)['seekable']);
fclose($fp);
var_dump(get_resource_type($fp));

echo "Done\n";
