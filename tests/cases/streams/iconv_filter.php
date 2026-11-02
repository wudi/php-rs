<?php
// convert.iconv.* stream filters (ext/iconv/iconv.c): the incremental codec
// keeps an incomplete multibyte tail as its stub across buckets.
$data = "テスト用のテキストです。iconv stream filter のテスト。\n";
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.SJIS', STREAM_FILTER_WRITE);
fwrite($f, $data);
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);

// read side: SJIS -> UTF-8, one small read at a time so a character can
// straddle two buckets
$sjis = mb_convert_encoding("あいうえお\n", 'SJIS', 'UTF-8');
$f = fopen('php://temp', 'w+b');
fwrite($f, $sjis);
rewind($f);
stream_filter_append($f, 'convert.iconv.SJIS/UTF-8', STREAM_FILTER_READ);
$out = '';
while (!feof($f)) {
    $out .= fread($f, 3);
}
var_dump($out);
fclose($f);

// a character split across two writes is completed by the next bucket
$f = fopen('php://temp', 'w+b');
stream_filter_append($f, 'convert.iconv.UTF-8.UTF-16BE', STREAM_FILTER_WRITE);
fwrite($f, "\xC3");
fwrite($f, "\xA9");
rewind($f);
var_dump(bin2hex(stream_get_contents($f)));
fclose($f);

// an unknown charset makes the filter fail to create
var_dump(stream_filter_append(fopen('php://temp', 'w+b'), 'convert.iconv.NOPE/UTF-8'));
