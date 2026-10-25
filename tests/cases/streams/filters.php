<?php
// Built-in stream filters: string.*, convert.base64-*, convert.quoted-printable-*
// (ext/standard/filters.c) and the stream_filter_* API (streamsfuncs.c:1205).
var_dump(stream_get_filters());

$fp = tmpfile();
fwrite($fp, "this is a lowercase string.\n");
fseek($fp, 5);
stream_filter_append($fp, "string.toupper");
while (!feof($fp)) {
    echo fread($fp, 5);
}
fclose($fp);

// append on a read chain winds the already-buffered bytes through the filter
$m = fopen('php://memory', 'r+b');
fwrite($m, '123');
rewind($m);
$f = stream_filter_append($m, 'string.rot13', STREAM_FILTER_READ);
var_dump(get_resource_type($f));
$out = '';
while (!feof($m)) {
    $out .= stream_get_line($m, 1024);
}
var_dump($out);
fclose($m);

// quoted-printable-encode with the line-length / line-break-chars parameters
foreach ([74, 6] as $len) {
    $fd = fopen('php://temp', 'w+');
    fwrite($fd, "FIRST  \nSECOND");
    rewind($fd);
    stream_filter_append($fd, 'convert.quoted-printable-encode', STREAM_FILTER_READ, [
        'line-break-chars' => "\n",
        'line-length' => $len,
    ]);
    var_dump(stream_get_contents($fd, -1, 0));
    fclose($fd);
}

// base64 encode/decode round trip through a write chain
$t = fopen('php://temp', 'w+');
stream_filter_append($t, 'convert.base64-encode', STREAM_FILTER_WRITE);
fwrite($t, 'hello world!');
rewind($t);
var_dump(fread($t, 100));
fclose($t);
foreach (['aGVsbG8=', 'cm91bmQgdHJpcA=='] as $b64) {
    $d = fopen('php://temp', 'w+');
    stream_filter_append($d, 'convert.base64-decode', STREAM_FILTER_WRITE);
    fwrite($d, $b64);
    rewind($d);
    var_dump(fread($d, 100));
    fclose($d);
}

// an unknown name warns and returns false
$z = fopen('php://memory', 'r+');
var_dump(stream_filter_append($z, 'no.such.filter'));
fclose($z);
