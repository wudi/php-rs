<?php
// requires: bz2

// ---- stream filters on file streams
$text = 'I am the very model of a modern major general.';
$f = '/tmp/php-bz2-filter-out.bz2';
$fp = fopen($f, 'w');
stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE);
fwrite($fp, $text);
fclose($fp);

$fp = fopen($f, 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(fread($fp, 100));
fclose($fp);

// ---- filter chain with base64 (close-time flush must reach both filters)
$fp = fopen('php://memory', 'w+b');
stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE);
stream_filter_append($fp, 'convert.base64-encode', STREAM_FILTER_WRITE);
fwrite($fp, 'hello');
rewind($fp);
$enc = stream_get_contents($fp);
fclose($fp);
var_dump($enc);

$fp = fopen('php://memory', 'w+b');
fwrite($fp, $enc);
rewind($fp);
stream_filter_append($fp, 'convert.base64-decode', STREAM_FILTER_READ);
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(stream_get_contents($fp));
fclose($fp);

// ---- concatenated streams
$two = bzcompress('first-') . bzcompress('-second');
file_put_contents('/tmp/php-bz2-concat.bz2', $two);
$fp = fopen('/tmp/php-bz2-concat.bz2', 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ, ['concatenated' => true]);
var_dump(stream_get_contents($fp));
fclose($fp);

// ---- decompress of broken data notices and fails
file_put_contents('/tmp/php-bz2-broken.bz2', 'this is not bzip2 data at all');
$fp = fopen('/tmp/php-bz2-broken.bz2', 'r');
stream_filter_append($fp, 'bzip2.decompress', STREAM_FILTER_READ);
var_dump(fread($fp, 64));
fclose($fp);

// ---- filter params validation
$fp = fopen('php://memory', 'w+b');
var_dump(@stream_filter_append($fp, 'bzip2.compress', STREAM_FILTER_WRITE, ['blocks' => 99]));
fclose($fp);

echo "Done\n";
